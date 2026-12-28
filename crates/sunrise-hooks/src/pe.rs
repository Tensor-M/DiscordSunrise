use std::fs::OpenOptions;
use std::io::Read;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

use rustc_hash::FxHashMap;
use sha2::{Digest, Sha256};
use sunrise_abi::{BuildFingerprint, LOCATOR_SCHEMA_VERSION};

use crate::error::HooksError;

const FILE_SHARE_ALL: u32 = 0x0000_0001 | 0x0000_0002 | 0x0000_0004;
const IMAGE_DOS_SIGNATURE: u16 = 0x5A4D;
const IMAGE_NT_SIGNATURE: u32 = 0x0000_4550;
const IMAGE_NT_OPTIONAL_HDR64_MAGIC: u16 = 0x020B;
const IMAGE_REL_BASED_DIR64: u16 = 10;
const IMAGE_GUARD_CF_FUNCTION_TABLE_SIZE_SHIFT: u32 = 28;
const VS_FIXEDFILEINFO_SIGNATURE: u32 = 0xFEEF_04BD;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeSection {
    pub name: [u8; 8],
    pub virtual_size: u32,
    pub virtual_address: u32,
    pub raw_size: u32,
    pub raw_offset: u32,
    pub characteristics: u32,
}

impl PeSection {
    pub fn name_str(&self) -> &str {
        let len = self.name.iter().position(|&b| b == 0).unwrap_or(8);
        std::str::from_utf8(&self.name[..len]).unwrap_or("")
    }

    pub fn contains_rva(&self, rva: u32) -> bool {
        let span = self.virtual_size.max(self.raw_size);
        rva >= self.virtual_address && rva < self.virtual_address.saturating_add(span)
    }

    pub fn rva_to_raw(&self, rva: u32) -> Option<usize> {
        let delta = rva.checked_sub(self.virtual_address)?;
        if delta < self.raw_size {
            Some((self.raw_offset as usize).checked_add(delta as usize)?)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataDirectory {
    pub rva: u32,
    pub size: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeFunction {
    pub begin_rva: u32,
    pub end_rva: u32,
    pub unwind_rva: u32,
}

impl RuntimeFunction {
    pub fn len(&self) -> u32 {
        self.end_rva.saturating_sub(self.begin_rva)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardCfInfo {
    pub guard_flags: u32,
    pub cf_check_rva: u32,
    pub cf_dispatch_rva: u32,
    pub table_rva: u32,
    pub count: usize,
    pub entry_stride: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportEntry {
    pub dll: String,
    pub name: String,
    pub iat_rva: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RustLocation {
    pub loc_rva: u32,
    pub path_rva: u32,
    pub path_len: u32,
    pub line: u32,
    pub col: u32,
}

pub struct PeImage {
    bytes: Vec<u8>,
    pub file_size: u64,
    pub image_base: u64,
    pub size_of_image: u32,
    pub entry_rva: u32,
    pub dll_characteristics: u16,
    pub data_dirs: [DataDirectory; 16],
    pub sections: Vec<PeSection>,
    pub text: PeSection,
    pub rdata: PeSection,
    pub data: PeSection,
    pub pdata: Option<PeSection>,
    pub reloc: Option<PeSection>,
    pub rsrc: Option<PeSection>,
    pub guard_cf: Option<GuardCfInfo>,
    pdata_count: usize,
    pdata_raw_offset: usize,
}

impl PeImage {
    pub fn open_readonly(path: &Path) -> Result<Self, HooksError> {
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_ALL)
            .open(path)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let file_size = bytes.len() as u64;
        Self::parse(bytes, file_size)
    }

    fn parse(bytes: Vec<u8>, file_size: u64) -> Result<Self, HooksError> {
        if bytes.len() < 0x100 {
            return Err(HooksError::InvalidPe("file too small".to_owned()));
        }
        if read_u16(&bytes, 0)? != IMAGE_DOS_SIGNATURE {
            return Err(HooksError::InvalidPe("missing MZ signature".to_owned()));
        }
        let e_lfanew = read_u32(&bytes, 0x3C)? as usize;
        if read_u32(&bytes, e_lfanew)? != IMAGE_NT_SIGNATURE {
            return Err(HooksError::InvalidPe("missing PE signature".to_owned()));
        }
        let coff_off = e_lfanew
            .checked_add(4)
            .ok_or_else(|| HooksError::InvalidPe("coff header offset overflow".to_owned()))?;
        let opt_off = coff_off
            .checked_add(20)
            .ok_or_else(|| HooksError::InvalidPe("optional header offset overflow".to_owned()))?;
        let num_sections = read_u16(&bytes, coff_off + 2)? as usize;
        let opt_size = read_u16(&bytes, coff_off + 16)? as usize;
        if opt_size < 112 {
            return Err(HooksError::InvalidPe(
                "optional header too small for PE32+".to_owned(),
            ));
        }
        let opt_end = opt_off
            .checked_add(opt_size)
            .ok_or_else(|| HooksError::InvalidPe("optional header offset overflow".to_owned()))?;
        let opt_bytes = bytes
            .get(opt_off..opt_end)
            .ok_or_else(|| HooksError::InvalidPe("truncated optional header".to_owned()))?;
        if read_u16(opt_bytes, 0)? != IMAGE_NT_OPTIONAL_HDR64_MAGIC {
            return Err(HooksError::InvalidPe("expected PE32+ image".to_owned()));
        }
        let entry_rva = read_u32(opt_bytes, 16)?;
        let image_base = read_u64(opt_bytes, 24)?;
        let size_of_image = read_u32(opt_bytes, 56)?;
        let dll_characteristics = read_u16(opt_bytes, 70)?;
        let num_rvas = read_u32(opt_bytes, 108)? as usize;

        let max_dirs = ((opt_size - 112) / 8).min(16);
        let mut data_dirs = [DataDirectory { rva: 0, size: 0 }; 16];
        for (i, dir) in data_dirs.iter_mut().enumerate().take(num_rvas.min(max_dirs)) {
            let off = 112 + i * 8;
            dir.rva = read_u32(opt_bytes, off)?;
            dir.size = read_u32(opt_bytes, off + 4)?;
        }

        let sec_table_off = opt_end;
        let mut sections = Vec::with_capacity(num_sections);
        for i in 0..num_sections {
            let off = i
                .checked_mul(40)
                .and_then(|delta| sec_table_off.checked_add(delta))
                .ok_or_else(|| HooksError::InvalidPe("section header offset overflow".to_owned()))?;
            if off.checked_add(40).is_none_or(|end| end > bytes.len()) {
                return Err(HooksError::InvalidPe("truncated section table".to_owned()));
            }
            let mut name = [0u8; 8];
            name.copy_from_slice(&bytes[off..off + 8]);
            let raw_offset = read_u32(&bytes, off + 20)?;
            if (raw_offset as usize) > bytes.len() {
                return Err(HooksError::InvalidPe(
                    "section raw offset exceeds file size".to_owned(),
                ));
            }
            sections.push(PeSection {
                name,
                virtual_size: read_u32(&bytes, off + 8)?,
                virtual_address: read_u32(&bytes, off + 12)?,
                raw_size: read_u32(&bytes, off + 16)?,
                raw_offset,
                characteristics: read_u32(&bytes, off + 36)?,
            });
        }

        let text = sections
            .iter()
            .copied()
            .find(|s| s.name_str() == ".text")
            .ok_or_else(|| HooksError::SectionNotFound(".text".to_owned()))?;
        let rdata = sections
            .iter()
            .copied()
            .find(|s| s.name_str() == ".rdata")
            .ok_or_else(|| HooksError::SectionNotFound(".rdata".to_owned()))?;
        let data = sections
            .iter()
            .copied()
            .find(|s| s.name_str() == ".data")
            .ok_or_else(|| HooksError::SectionNotFound(".data".to_owned()))?;
        let pdata = sections.iter().copied().find(|s| s.name_str() == ".pdata");
        let reloc = sections.iter().copied().find(|s| s.name_str() == ".reloc");
        let rsrc = sections.iter().copied().find(|s| s.name_str() == ".rsrc");

        let (pdata_raw_offset, pdata_count) = if let Some(pd) = pdata {
            let avail = (pd.virtual_size.min(pd.raw_size) as usize)
                .min(bytes.len().saturating_sub(pd.raw_offset as usize));
            (pd.raw_offset as usize, avail / 12)
        } else {
            (0, 0)
        };

        let mut pe = Self {
            bytes,
            file_size,
            image_base,
            size_of_image,
            entry_rva,
            dll_characteristics,
            data_dirs,
            sections,
            text,
            rdata,
            data,
            pdata,
            reloc,
            rsrc,
            guard_cf: None,
            pdata_count,
            pdata_raw_offset,
        };
        pe.guard_cf = pe.parse_guard_cf();
        Ok(pe)
    }

    pub fn raw_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn section_bytes(&self, sec: &PeSection) -> &[u8] {
        let start = sec.raw_offset as usize;
        if start >= self.bytes.len() {
            return &[];
        }
        let len = (sec.raw_size as usize).min(self.bytes.len() - start);
        &self.bytes[start..start + len]
    }

    pub fn text_bytes(&self) -> &[u8] {
        self.section_bytes(&self.text)
    }

    pub fn rdata_bytes(&self) -> &[u8] {
        self.section_bytes(&self.rdata)
    }

    fn section_for_rva(&self, rva: u32) -> Option<&PeSection> {
        if self.text.contains_rva(rva) {
            return Some(&self.text);
        }
        if self.rdata.contains_rva(rva) {
            return Some(&self.rdata);
        }
        if self.data.contains_rva(rva) {
            return Some(&self.data);
        }
        self.sections.iter().find(|sec| sec.contains_rva(rva))
    }

    fn rva_section_tail(&self, rva: u32) -> Option<&[u8]> {
        let sec = self.section_for_rva(rva)?;
        let raw = sec.rva_to_raw(rva)?;
        let sec_end = (sec.raw_offset as usize)
            .checked_add(sec.raw_size as usize)?
            .min(self.bytes.len());
        if raw > sec_end {
            return None;
        }
        self.bytes.get(raw..sec_end)
    }

    pub fn rva_to_raw(&self, rva: u32) -> Option<usize> {
        self.section_for_rva(rva)?.rva_to_raw(rva)
    }

    pub fn va_to_rva(&self, va: u64) -> Option<u32> {
        let diff = va.checked_sub(self.image_base)?;
        if diff < self.size_of_image as u64 {
            Some(diff as u32)
        } else {
            None
        }
    }

    pub fn slice_rva(&self, rva: u32, len: usize) -> Option<&[u8]> {
        self.rva_section_tail(rva)?.get(..len)
    }

    pub fn read_u32_rva(&self, rva: u32) -> Option<u32> {
        let bytes = self.slice_rva(rva, 4)?;
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn read_u64_rva(&self, rva: u32) -> Option<u64> {
        let bytes = self.slice_rva(rva, 8)?;
        Some(u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    pub fn pdata_count(&self) -> usize {
        self.pdata_count
    }

    pub fn pdata_entry(&self, index: usize) -> Option<RuntimeFunction> {
        if index >= self.pdata_count {
            return None;
        }
        let off = self.pdata_raw_offset + index * 12;
        let bytes = self.bytes.get(off..off + 12)?;
        Some(RuntimeFunction {
            begin_rva: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            end_rva: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            unwind_rva: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
        })
    }

    pub fn find_function(&self, rva: u32) -> Option<RuntimeFunction> {
        let mut lo = 0usize;
        let mut hi = self.pdata_count;
        let base = self.pdata_raw_offset;
        let bytes = self.raw_bytes();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let off = base + mid * 12;
            let begin = u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]);
            if rva < begin {
                hi = mid;
            } else {
                let end = u32::from_le_bytes([
                    bytes[off + 4],
                    bytes[off + 5],
                    bytes[off + 6],
                    bytes[off + 7],
                ]);
                if rva >= end {
                    lo = mid + 1;
                } else {
                    let unwind = u32::from_le_bytes([
                        bytes[off + 8],
                        bytes[off + 9],
                        bytes[off + 10],
                        bytes[off + 11],
                    ]);
                    return Some(RuntimeFunction {
                        begin_rva: begin,
                        end_rva: end,
                        unwind_rva: unwind,
                    });
                }
            }
        }
        None
    }

    pub fn function_bytes(&self, func: RuntimeFunction) -> Option<&[u8]> {
        self.slice_rva(func.begin_rva, func.len() as usize)
    }

    fn parse_guard_cf(&self) -> Option<GuardCfInfo> {
        let lc_dir = self.data_dirs[10];
        if lc_dir.rva == 0 || lc_dir.size < 0x98 {
            return None;
        }
        let lc = self.slice_rva(lc_dir.rva, 0xA0)?;
        let cf_check_va = u64::from_le_bytes(lc[0x70..0x78].try_into().ok()?);
        let cf_dispatch_va = u64::from_le_bytes(lc[0x78..0x80].try_into().ok()?);
        let table_va = u64::from_le_bytes(lc[0x80..0x88].try_into().ok()?);
        let count = u64::from_le_bytes(lc[0x88..0x90].try_into().ok()?) as usize;
        let guard_flags = u32::from_le_bytes(lc[0x90..0x94].try_into().ok()?);
        let extra = ((guard_flags >> IMAGE_GUARD_CF_FUNCTION_TABLE_SIZE_SHIFT) & 0x0F) as usize;
        let entry_stride = 4 + extra;
        let table_rva = self.va_to_rva(table_va)?;
        Some(GuardCfInfo {
            guard_flags,
            cf_check_rva: self.va_to_rva(cf_check_va).unwrap_or(0),
            cf_dispatch_rva: self.va_to_rva(cf_dispatch_va).unwrap_or(0),
            table_rva,
            count,
            entry_stride,
        })
    }

    pub fn guard_cf_count(&self) -> usize {
        self.guard_cf.map(|g| g.count).unwrap_or(0)
    }

    pub fn is_guard_cf_target(&self, rva: u32) -> bool {
        let Some(cfg) = self.guard_cf else {
            return false;
        };
        let Some(total) = cfg.count.checked_mul(cfg.entry_stride) else {
            return false;
        };
        let Some(table) = self.slice_rva(cfg.table_rva, total) else {
            return false;
        };
        let mut lo = 0usize;
        let mut hi = cfg.count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let off = mid * cfg.entry_stride;
            let val = u32::from_le_bytes([table[off], table[off + 1], table[off + 2], table[off + 3]]);
            if rva < val {
                hi = mid;
            } else if rva > val {
                lo = mid + 1;
            } else {
                return true;
            }
        }
        false
    }

    pub fn enumerate_imports(&self) -> Vec<ImportEntry> {
        let mut out = Vec::new();
        let dir = self.data_dirs[1];
        if dir.rva == 0 {
            return out;
        }
        let Some(mut pos) = self.rva_to_raw(dir.rva) else {
            return out;
        };
        let bytes = self.raw_bytes();
        while pos.checked_add(20).is_some_and(|end| end <= bytes.len()) {
            let (Ok(ilt_rva), Ok(name_rva), Ok(iat_rva)) = (
                read_u32(bytes, pos),
                read_u32(bytes, pos + 12),
                read_u32(bytes, pos + 16),
            ) else {
                break;
            };
            if name_rva == 0 {
                break;
            }
            if let Some(dll) = self.read_cstr_rva(name_rva) {
                let thunk_rva = if ilt_rva != 0 { ilt_rva } else { iat_rva };
                if let Some(mut tpos) = self.rva_to_raw(thunk_rva) {
                    let mut idx = 0u32;
                    while let Ok(thunk) = read_u64(bytes, tpos) {
                        if thunk == 0 {
                            break;
                        }
                        if (thunk >> 63) == 0 {
                            let hint_name_rva = (thunk & 0x7FFF_FFFF) as u32;
                            if let (Some(fn_name_rva), Some(entry_iat_rva)) = (
                                hint_name_rva.checked_add(2),
                                idx.checked_mul(8).and_then(|off| iat_rva.checked_add(off)),
                            ) && let Some(fn_name) = self.read_cstr_rva(fn_name_rva)
                            {
                                out.push(ImportEntry {
                                    dll: dll.clone(),
                                    name: fn_name,
                                    iat_rva: entry_iat_rva,
                                });
                            }
                        }
                        let Some(next_tpos) = tpos.checked_add(8) else {
                            break;
                        };
                        tpos = next_tpos;
                        let Some(next_idx) = idx.checked_add(1) else {
                            break;
                        };
                        idx = next_idx;
                    }
                }
            }
            pos += 20;
        }
        out
    }

    pub fn find_import_iat_rva(&self, dll_name: &str, fn_name: &str) -> Option<u32> {
        let dll_lower = dll_name.to_ascii_lowercase();
        self.enumerate_imports()
            .into_iter()
            .find(|e| e.dll.eq_ignore_ascii_case(&dll_lower) && e.name == fn_name)
            .map(|e| e.iat_rva)
    }

    pub fn read_cstr_rva(&self, rva: u32) -> Option<String> {
        let tail = self.rva_section_tail(rva)?;
        let end = memchr::memchr(0, tail).unwrap_or(tail.len().min(256));
        Some(String::from_utf8_lossy(&tail[..end]).into_owned())
    }

    pub fn scan_rdata_relocs_and_locations(
        &self,
        rs_suffixes: &[&str],
    ) -> (FxHashMap<u32, Vec<u32>>, FxHashMap<usize, Vec<RustLocation>>) {
        let mut ptr_targets: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        let mut loc_matches: FxHashMap<usize, Vec<RustLocation>> = FxHashMap::default();

        let dir = self.data_dirs[5];
        if dir.rva == 0 || dir.size == 0 {
            return (ptr_targets, loc_matches);
        }
        let Some(reloc_start) = self.rva_to_raw(dir.rva) else {
            return (ptr_targets, loc_matches);
        };
        let bytes = self.raw_bytes();
        let reloc_end = reloc_start
            .saturating_add(dir.size as usize)
            .min(bytes.len());
        let rdata_va = self.rdata.virtual_address;
        let rdata_end = rdata_va.saturating_add(self.rdata.virtual_size);
        let rdata_raw = self.rdata.raw_offset as usize;
        let rdata_raw_end = rdata_raw
            .saturating_add(self.rdata.raw_size as usize)
            .min(bytes.len());
        let text_va = self.text.virtual_address;
        let text_end = text_va.saturating_add(self.text.virtual_size);
        let img_base = self.image_base;
        let img_end = img_base.saturating_add(self.size_of_image as u64);

        let normalized_suffixes: Vec<Vec<u8>> = rs_suffixes
            .iter()
            .map(|s| s.replace('\\', "/").into_bytes())
            .collect();

        let mut pos = reloc_start;
        while pos.checked_add(8).is_some_and(|end| end <= reloc_end) {
            let (Ok(page_rva), Ok(block_size)) = (read_u32(bytes, pos), read_u32(bytes, pos + 4))
            else {
                break;
            };
            let block_size = block_size as usize;
            let Some(next_pos) = pos.checked_add(block_size) else {
                break;
            };
            if block_size < 8 || next_pos > reloc_end {
                break;
            }
            let n_entries = (block_size - 8) / 2;
            let entries_off = pos + 8;
            for i in 0..n_entries {
                let eoff = entries_off + i * 2;
                let entry = u16::from_le_bytes([bytes[eoff], bytes[eoff + 1]]);
                if (entry >> 12) != IMAGE_REL_BASED_DIR64 {
                    continue;
                }
                let Some(loc_rva) = page_rva.checked_add((entry & 0x0FFF) as u32) else {
                    continue;
                };
                if loc_rva < rdata_va || loc_rva >= rdata_end {
                    continue;
                }
                let Some(raw) = rdata_raw.checked_add((loc_rva - rdata_va) as usize) else {
                    continue;
                };
                if raw.checked_add(8).is_none_or(|end| end > rdata_raw_end) {
                    continue;
                }
                let Ok(target_va) = read_u64(bytes, raw) else {
                    continue;
                };
                if target_va < img_base || target_va >= img_end {
                    continue;
                }
                let target_rva = (target_va - img_base) as u32;
                if target_rva >= text_va && target_rva < text_end {
                    ptr_targets.entry(target_rva).or_default().push(loc_rva);
                    continue;
                }
                if target_rva < rdata_va || target_rva >= rdata_end {
                    continue;
                }
                if raw.checked_add(24).is_none_or(|end| end > rdata_raw_end) {
                    continue;
                }
                let Ok(path_len) = read_u64(bytes, raw + 8) else {
                    continue;
                };
                if !(8..=320).contains(&path_len) {
                    continue;
                }
                let path_len_u = path_len as usize;
                let Some(path_raw) = rdata_raw.checked_add((target_rva - rdata_va) as usize) else {
                    continue;
                };
                let Some(path_end) = path_raw.checked_add(path_len_u) else {
                    continue;
                };
                if path_end > rdata_raw_end {
                    continue;
                }
                let path_bytes = &bytes[path_raw..path_end];
                if path_bytes.len() >= 3 && &path_bytes[path_bytes.len() - 3..] == b".rs" {
                    let (Ok(line), Ok(col)) =
                        (read_u32(bytes, raw + 16), read_u32(bytes, raw + 20))
                    else {
                        continue;
                    };
                    if line == 0 || line > 200_000 || col > 4_000 {
                        continue;
                    }
                    for (idx, suffix) in normalized_suffixes.iter().enumerate() {
                        if path_ends_with_normalized(path_bytes, suffix) {
                            loc_matches.entry(idx).or_default().push(RustLocation {
                                loc_rva,
                                path_rva: target_rva,
                                path_len: path_len as u32,
                                line,
                                col,
                            });
                        }
                    }
                }
            }
            pos = next_pos;
        }
        (ptr_targets, loc_matches)
    }

    pub fn extract_file_version(&self) -> String {
        if let Some(rsrc) = self.rsrc {
            let bytes = self.section_bytes(&rsrc);
            if let Some(v) = extract_utf16_string_info(bytes, "FileVersion") {
                return v;
            }
            let sig = VS_FIXEDFILEINFO_SIGNATURE.to_le_bytes();
            if let Some(pos) = memchr::memmem::find(bytes, &sig)
                && let (Some(ms_off), Some(ls_off)) = (pos.checked_add(8), pos.checked_add(12))
                && let (Ok(ms), Ok(ls)) = (read_u32(bytes, ms_off), read_u32(bytes, ls_off))
            {
                let major = ms >> 16;
                let minor = ms & 0xFFFF;
                let build = ls >> 16;
                let rev = ls & 0xFFFF;
                if rev == 0 {
                    return format!("{major}.{minor}.{build}");
                }
                return format!("{major}.{minor}.{build}.{rev}");
            }
        }
        "0.0.0".to_owned()
    }

    pub fn compute_fingerprint(&self) -> BuildFingerprint {
        let mut hasher = blake3::Hasher::new();
        let raw = self.raw_bytes();
        let header_len = raw.len().min(65_536);
        hasher.update(&raw[..header_len]);
        hasher.update(&self.file_size.to_le_bytes());
        hasher.update(&self.size_of_image.to_le_bytes());
        hasher.update(&self.entry_rva.to_le_bytes());

        for sec in [&self.text, &self.rdata] {
            let sbytes = self.section_bytes(sec);
            let window = 65_536usize;
            if sbytes.len() <= window * 4 {
                hasher.update(sbytes);
            } else {
                let step = (sbytes.len() - window) / 3;
                for i in 0..4 {
                    let start = i * step;
                    hasher.update(&sbytes[start..start + window]);
                }
            }
        }

        BuildFingerprint {
            file_version: self.extract_file_version(),
            file_size: self.file_size,
            image_size: self.size_of_image,
            sampled_blake3: hasher.finalize().to_hex().to_string(),
            schema_version: LOCATOR_SCHEMA_VERSION,
        }
    }

    pub fn compute_full_sha256(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.raw_bytes());
        hex::encode(hasher.finalize())
    }
}

fn extract_utf16_string_info(rsrc: &[u8], key: &str) -> Option<String> {
    let mut needle = Vec::with_capacity((key.len() + 1) * 2);
    for unit in key.encode_utf16() {
        needle.extend_from_slice(&unit.to_le_bytes());
    }
    needle.extend_from_slice(&0u16.to_le_bytes());

    let pos = memchr::memmem::find(rsrc, &needle)?;
    let mut cursor = pos + needle.len();
    while cursor + 2 <= rsrc.len() {
        let u = u16::from_le_bytes([rsrc[cursor], rsrc[cursor + 1]]);
        if u != 0 {
            break;
        }
        cursor += 2;
    }
    let mut units = Vec::new();
    while cursor + 2 <= rsrc.len() && units.len() < 64 {
        let u = u16::from_le_bytes([rsrc[cursor], rsrc[cursor + 1]]);
        if u == 0 {
            break;
        }
        units.push(u);
        cursor += 2;
    }
    if units.is_empty() {
        return None;
    }
    let s = String::from_utf16(&units).ok()?;
    let trimmed = s.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    Some(trimmed.to_owned())
}

fn path_ends_with_normalized(path: &[u8], normalized_suffix: &[u8]) -> bool {
    if path.len() < normalized_suffix.len() {
        return false;
    }
    let tail = &path[path.len() - normalized_suffix.len()..];
    tail.iter().zip(normalized_suffix.iter()).all(|(&a, &b)| {
        let norm_a = if a == b'\\' { b'/' } else { a };
        norm_a == b
    })
}

fn read_u16(bytes: &[u8], off: usize) -> Result<u16, HooksError> {
    let end = off
        .checked_add(2)
        .ok_or_else(|| HooksError::InvalidPe("unexpected eof".to_owned()))?;
    let slice = bytes
        .get(off..end)
        .ok_or_else(|| HooksError::InvalidPe("unexpected eof".to_owned()))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], off: usize) -> Result<u32, HooksError> {
    let end = off
        .checked_add(4)
        .ok_or_else(|| HooksError::InvalidPe("unexpected eof".to_owned()))?;
    let slice = bytes
        .get(off..end)
        .ok_or_else(|| HooksError::InvalidPe("unexpected eof".to_owned()))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64(bytes: &[u8], off: usize) -> Result<u64, HooksError> {
    let end = off
        .checked_add(8)
        .ok_or_else(|| HooksError::InvalidPe("unexpected eof".to_owned()))?;
    let slice = bytes
        .get(off..end)
        .ok_or_else(|| HooksError::InvalidPe("unexpected eof".to_owned()))?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    const E_LFANEW: usize = 0x80;
    const OPT_OFF: usize = E_LFANEW + 24;
    const OPT_SIZE: usize = 0xF0;
    const SEC_TABLE_OFF: usize = OPT_OFF + OPT_SIZE;

    struct SectionSpec<'a> {
        name: &'a [u8],
        virtual_size: u32,
        virtual_address: u32,
        raw_size: u32,
        raw_offset: u32,
    }

    fn write_u16(buf: &mut [u8], off: usize, val: u16) {
        buf[off..off + 2].copy_from_slice(&val.to_le_bytes());
    }

    fn write_u32(buf: &mut [u8], off: usize, val: u32) {
        buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn write_u64(buf: &mut [u8], off: usize, val: u64) {
        buf[off..off + 8].copy_from_slice(&val.to_le_bytes());
    }

    fn build_minimal_pe(file_len: usize, sections: &[SectionSpec<'_>]) -> Vec<u8> {
        let mut buf = vec![0u8; file_len];
        write_u16(&mut buf, 0, IMAGE_DOS_SIGNATURE);
        write_u32(&mut buf, 0x3C, E_LFANEW as u32);
        write_u32(&mut buf, E_LFANEW, IMAGE_NT_SIGNATURE);
        write_u16(&mut buf, E_LFANEW + 6, sections.len() as u16);
        write_u16(&mut buf, E_LFANEW + 20, OPT_SIZE as u16);
        write_u16(&mut buf, OPT_OFF, IMAGE_NT_OPTIONAL_HDR64_MAGIC);
        write_u32(&mut buf, OPT_OFF + 16, 0x1000);
        write_u64(&mut buf, OPT_OFF + 24, 0x0000_0001_4000_0000);
        write_u32(&mut buf, OPT_OFF + 56, 0x8000);
        write_u32(&mut buf, OPT_OFF + 108, 16);

        for (idx, sec) in sections.iter().enumerate() {
            let off = SEC_TABLE_OFF + idx * 40;
            let copy_len = sec.name.len().min(8);
            buf[off..off + copy_len].copy_from_slice(&sec.name[..copy_len]);
            write_u32(&mut buf, off + 8, sec.virtual_size);
            write_u32(&mut buf, off + 12, sec.virtual_address);
            write_u32(&mut buf, off + 16, sec.raw_size);
            write_u32(&mut buf, off + 20, sec.raw_offset);
        }
        buf
    }

    fn open_pe_from_bytes(bytes: &[u8]) -> Result<PeImage, HooksError> {
        let file = tempfile::NamedTempFile::new().expect("create temp PE");
        std::fs::write(file.path(), bytes).expect("write temp PE");
        PeImage::open_readonly(file.path())
    }

    #[test]
    fn parse_rejects_section_raw_offset_past_eof() {
        let buf = build_minimal_pe(
            0x1000,
            &[
                SectionSpec {
                    name: b".text",
                    virtual_size: 0x200,
                    virtual_address: 0x1000,
                    raw_size: 0x200,
                    raw_offset: 0x400,
                },
                SectionSpec {
                    name: b".rdata",
                    virtual_size: 0x200,
                    virtual_address: 0x2000,
                    raw_size: 0x200,
                    raw_offset: 0x2000, // exceeds file length 0x1000
                },
                SectionSpec {
                    name: b".data",
                    virtual_size: 0x200,
                    virtual_address: 0x3000,
                    raw_size: 0x200,
                    raw_offset: 0x800,
                },
            ],
        );

        let err = open_pe_from_bytes(&buf)
            .err()
            .expect("out-of-bounds raw_offset should fail");
        assert!(matches!(err, HooksError::InvalidPe(_)));
    }

    #[test]
    fn parse_allows_bss_section_and_section_bytes_handles_oob_section_without_panic() {
        let buf = build_minimal_pe(
            0x1000,
            &[
                SectionSpec {
                    name: b".text",
                    virtual_size: 0x200,
                    virtual_address: 0x1000,
                    raw_size: 0x200,
                    raw_offset: 0x400,
                },
                SectionSpec {
                    name: b".rdata",
                    virtual_size: 0x200,
                    virtual_address: 0x2000,
                    raw_size: 0x200,
                    raw_offset: 0x600,
                },
                SectionSpec {
                    name: b".data",
                    virtual_size: 0x200,
                    virtual_address: 0x3000,
                    raw_size: 0x200,
                    raw_offset: 0x800,
                },
                SectionSpec {
                    name: b".bss",
                    virtual_size: 0x400,
                    virtual_address: 0x4000,
                    raw_size: 0,
                    raw_offset: 0,
                },
            ],
        );

        let pe = open_pe_from_bytes(&buf).expect("valid PE with .bss should parse");
        assert_eq!(pe.text_bytes().len(), 0x200);

        let bss = pe
            .sections
            .iter()
            .find(|s| s.name_str() == ".bss")
            .expect(".bss section present");
        assert!(pe.section_bytes(bss).is_empty());

        let oob_sec = PeSection {
            name: *b".bad\0\0\0\0",
            virtual_size: 0x200,
            virtual_address: 0x5000,
            raw_size: 0x200,
            raw_offset: 0xFFFF_0000,
            characteristics: 0,
        };
        assert!(pe.section_bytes(&oob_sec).is_empty());
    }

    #[test]
    fn enumerate_imports_handles_overflowing_offsets_and_ordinal_imports() {
        let mut buf = build_minimal_pe(
            0x1000,
            &[
                SectionSpec {
                    name: b".text",
                    virtual_size: 0x200,
                    virtual_address: 0x1000,
                    raw_size: 0x200,
                    raw_offset: 0x400,
                },
                SectionSpec {
                    name: b".rdata",
                    virtual_size: 0x400,
                    virtual_address: 0x2000,
                    raw_size: 0x400,
                    raw_offset: 0x600,
                },
                SectionSpec {
                    name: b".data",
                    virtual_size: 0x200,
                    virtual_address: 0x3000,
                    raw_size: 0x200,
                    raw_offset: 0xA00,
                },
            ],
        );

        // Import directory at RVA 0x2000 (raw 0x600).
        write_u32(&mut buf, OPT_OFF + 120, 0x2000);
        write_u32(&mut buf, OPT_OFF + 124, 60);

        // Descriptor 0: valid import + ordinal import.
        write_u32(&mut buf, 0x600, 0x2080); // ILT RVA
        write_u32(&mut buf, 0x600 + 12, 0x2100); // DLL name RVA
        write_u32(&mut buf, 0x600 + 16, 0x2200); // IAT RVA

        // Descriptor 1: overflowing iat_rva + idx * 8 on second entry.
        write_u32(&mut buf, 0x614, 0x20A0); // ILT RVA
        write_u32(&mut buf, 0x614 + 12, 0x2100); // DLL name RVA
        write_u32(&mut buf, 0x614 + 16, u32::MAX - 4); // overflows when idx >= 1

        // Descriptor 0 ILT at RVA 0x2080 (raw 0x680): ordinal import, then named import.
        write_u64(&mut buf, 0x680, (1u64 << 63) | 42);
        write_u64(&mut buf, 0x688, 0x2120);
        write_u64(&mut buf, 0x690, 0);

        // Descriptor 1 ILT at RVA 0x20A0 (raw 0x6A0): two named imports.
        write_u64(&mut buf, 0x6A0, 0x2120); // idx 0 -> u32::MAX - 4 (valid)
        write_u64(&mut buf, 0x6A8, 0x2120); // idx 1 -> overflows u32 (must be skipped)
        write_u64(&mut buf, 0x6B0, 0);

        // DLL name at RVA 0x2100 (raw 0x700)
        buf[0x700..0x70C].copy_from_slice(b"user32.dll\0\0");
        // Hint/Name at RVA 0x2120 (raw 0x720)
        buf[0x722..0x72E].copy_from_slice(b"PeekMessageW");
        buf[0x72E] = 0;

        let pe = open_pe_from_bytes(&buf).expect("parse PE with imports");
        let imports = pe.enumerate_imports();
        assert_eq!(imports.len(), 2);
        assert_eq!(imports[0].dll, "user32.dll");
        assert_eq!(imports[0].name, "PeekMessageW");
        assert_eq!(imports[0].iat_rva, 0x2208); // idx 1 after skipped ordinal at idx 0
        assert_eq!(imports[1].iat_rva, u32::MAX - 4);
    }

    #[test]
    fn scan_rdata_relocs_handles_overflowing_sizes_and_page_rva() {
        let mut buf = build_minimal_pe(
            0x1000,
            &[
                SectionSpec {
                    name: b".text",
                    virtual_size: 0x200,
                    virtual_address: 0x1000,
                    raw_size: 0x200,
                    raw_offset: 0x400,
                },
                SectionSpec {
                    name: b".rdata",
                    virtual_size: 0x200,
                    virtual_address: 0x2000,
                    raw_size: 0x200,
                    raw_offset: 0x600,
                },
                SectionSpec {
                    name: b".data",
                    virtual_size: 0x200,
                    virtual_address: 0x3000,
                    raw_size: 0x200,
                    raw_offset: 0x800,
                },
                SectionSpec {
                    name: b".reloc",
                    virtual_size: 0x200,
                    virtual_address: 0x4000,
                    raw_size: 0x200,
                    raw_offset: 0xA00,
                },
            ],
        );

        // Relocation directory (index 5) with huge size to test saturating_add.
        write_u32(&mut buf, OPT_OFF + 112 + 5 * 8, 0x4000);
        write_u32(&mut buf, OPT_OFF + 112 + 5 * 8 + 4, u32::MAX);

        // Block 0 at raw 0xA00: page_rva near u32::MAX so page_rva + offset overflows.
        write_u32(&mut buf, 0xA00, u32::MAX - 2);
        write_u32(&mut buf, 0xA04, 12);
        write_u16(&mut buf, 0xA08, (IMAGE_REL_BASED_DIR64 << 12) | 0x0010); // overflows
        write_u16(&mut buf, 0xA0A, 0);

        // Block 1 at raw 0xA0C: valid relocation pointing from .rdata to .text.
        write_u32(&mut buf, 0xA0C, 0x2000);
        write_u32(&mut buf, 0xA10, 12);
        write_u16(&mut buf, 0xA14, (IMAGE_REL_BASED_DIR64 << 12) | 0x0010);
        write_u16(&mut buf, 0xA16, 0);

        // Block 2 at raw 0xA18: overflowing block_size.
        write_u32(&mut buf, 0xA18, 0x2000);
        write_u32(&mut buf, 0xA1C, u32::MAX);

        // Put a valid pointer to .text (image_base + 0x1040) at .rdata + 0x10 (raw 0x610).
        write_u64(&mut buf, 0x610, 0x0000_0001_4000_0000 + 0x1040);

        let pe = open_pe_from_bytes(&buf).expect("parse PE with relocs");
        let (ptrs, locs) = pe.scan_rdata_relocs_and_locations(&["src/main.rs"]);
        assert_eq!(ptrs.get(&0x1040).map(Vec::as_slice), Some(&[0x2010][..]));
        assert!(locs.is_empty());
    }

    #[test]
    fn slice_rva_rejects_cross_section_reads_and_bss() {
        let mut buf = build_minimal_pe(
            0x1000,
            &[
                SectionSpec {
                    name: b".text",
                    virtual_size: 0x200,
                    virtual_address: 0x1000,
                    raw_size: 0x200,
                    raw_offset: 0x400,
                },
                SectionSpec {
                    name: b".rdata",
                    virtual_size: 0x200,
                    virtual_address: 0x2000,
                    raw_size: 0x200,
                    raw_offset: 0x600,
                },
                SectionSpec {
                    name: b".data",
                    virtual_size: 0x200,
                    virtual_address: 0x3000,
                    raw_size: 0x200,
                    raw_offset: 0x800,
                },
                SectionSpec {
                    name: b".bss",
                    virtual_size: 0x200,
                    virtual_address: 0x4000,
                    raw_size: 0,
                    raw_offset: 0,
                },
            ],
        );
        buf[0x5F0..0x600].fill(0xAA);
        buf[0x600..0x610].fill(0xBB);

        let pe = open_pe_from_bytes(&buf).expect("parse valid PE");
        // Reading strictly within .text succeeds.
        assert_eq!(pe.slice_rva(0x11F0, 0x10), Some(&[0xAA; 0x10][..]));
        // Reading past .text raw_size into adjacent .rdata raw bytes is rejected.
        assert_eq!(pe.slice_rva(0x11F0, 0x11), None);
        assert_eq!(pe.slice_rva(0x11F0, 0x20), None);
        // .bss has raw_size == 0 and must return None from slice_rva.
        assert_eq!(pe.slice_rva(0x4000, 0), None);
        assert_eq!(pe.slice_rva(0x4000, 4), None);
    }

    #[test]
    fn read_cstr_rva_and_guard_cf_respect_section_bounds() {
        let mut buf = build_minimal_pe(
            0x1000,
            &[
                SectionSpec {
                    name: b".text",
                    virtual_size: 0x200,
                    virtual_address: 0x1000,
                    raw_size: 0x200,
                    raw_offset: 0x400,
                },
                SectionSpec {
                    name: b".rdata",
                    virtual_size: 0x200,
                    virtual_address: 0x2000,
                    raw_size: 0x200,
                    raw_offset: 0x600,
                },
                SectionSpec {
                    name: b".data",
                    virtual_size: 0x200,
                    virtual_address: 0x3000,
                    raw_size: 0x200,
                    raw_offset: 0x800,
                },
            ],
        );

        // Place unterminated ASCII at end of .rdata and continuation bytes at start of .data.
        buf[0x7FC..0x800].copy_from_slice(b"ABCD");
        buf[0x800..0x805].copy_from_slice(b"EFGH\0");

        // Configure Load Config directory (index 10) at RVA 0x2000 (raw 0x600).
        write_u32(&mut buf, OPT_OFF + 112 + 10 * 8, 0x2000);
        write_u32(&mut buf, OPT_OFF + 112 + 10 * 8 + 4, 0xA0);
        let image_base: u64 = 0x0000_0001_4000_0000;
        // Guard CF table starts at RVA 0x21F8 (8 bytes left in .rdata), but claims 3 entries (12 bytes),
        // spilling 4 bytes into .data.
        write_u64(&mut buf, 0x600 + 0x80, image_base + 0x21F8);
        write_u64(&mut buf, 0x600 + 0x88, 3);
        write_u32(&mut buf, 0x600 + 0x90, 0);
        write_u32(&mut buf, 0x7F8, 0x1010);
        write_u32(&mut buf, 0x7FC, 0x1020);
        write_u32(&mut buf, 0x800, 0x1030);

        let pe = open_pe_from_bytes(&buf).expect("parse PE");
        // Overwrite .rdata end for cstr check via a second image so bytes aren't shared.
        assert!(!pe.is_guard_cf_target(0x1010));
        assert!(!pe.is_guard_cf_target(0x1030));

        // Now verify read_cstr_rva stops at .rdata boundary.
        buf[0x7FC..0x800].copy_from_slice(b"ABCD");
        buf[0x800..0x805].copy_from_slice(b"EFGH\0");
        let pe2 = open_pe_from_bytes(&buf).expect("parse PE for cstr");
        assert_eq!(pe2.read_cstr_rva(0x21FC).as_deref(), Some("ABCD"));
    }

    #[test]
    fn parse_rejects_truncated_opt_size() {
        let mut buf = build_minimal_pe(
            0x1000,
            &[
                SectionSpec {
                    name: b".text",
                    virtual_size: 0x200,
                    virtual_address: 0x1000,
                    raw_size: 0x200,
                    raw_offset: 0x400,
                },
                SectionSpec {
                    name: b".rdata",
                    virtual_size: 0x200,
                    virtual_address: 0x2000,
                    raw_size: 0x200,
                    raw_offset: 0x600,
                },
                SectionSpec {
                    name: b".data",
                    virtual_size: 0x200,
                    virtual_address: 0x3000,
                    raw_size: 0x200,
                    raw_offset: 0x800,
                },
            ],
        );

        // opt_size < 112 must be rejected.
        write_u16(&mut buf, E_LFANEW + 20, 104);
        let err = open_pe_from_bytes(&buf)
            .err()
            .expect("opt_size < 112 should fail");
        assert!(matches!(err, HooksError::InvalidPe(_)));

        // opt_off + opt_size exceeding file length must be rejected.
        write_u16(&mut buf, E_LFANEW + 20, 0x2000);
        let err = open_pe_from_bytes(&buf)
            .err()
            .expect("opt_size past EOF should fail");
        assert!(matches!(err, HooksError::InvalidPe(_)));
    }

    #[test]
    fn parse_clamps_data_directories_to_opt_size() {
        let short_opt_size: usize = 112 + 2 * 8; // 2 data directories (128 bytes)
        let sec_table_off = OPT_OFF + short_opt_size;
        let sections = [
            SectionSpec {
                name: b".text",
                virtual_size: 0x200,
                virtual_address: 0x1000,
                raw_size: 0x200,
                raw_offset: 0x400,
            },
            SectionSpec {
                name: b".rdata",
                virtual_size: 0x200,
                virtual_address: 0x2000,
                raw_size: 0x200,
                raw_offset: 0x600,
            },
            SectionSpec {
                name: b".data",
                virtual_size: 0x200,
                virtual_address: 0x3000,
                raw_size: 0x200,
                raw_offset: 0x800,
            },
        ];

        let mut buf = vec![0u8; 0x1000];
        write_u16(&mut buf, 0, IMAGE_DOS_SIGNATURE);
        write_u32(&mut buf, 0x3C, E_LFANEW as u32);
        write_u32(&mut buf, E_LFANEW, IMAGE_NT_SIGNATURE);
        write_u16(&mut buf, E_LFANEW + 6, sections.len() as u16);
        write_u16(&mut buf, E_LFANEW + 20, short_opt_size as u16);
        write_u16(&mut buf, OPT_OFF, IMAGE_NT_OPTIONAL_HDR64_MAGIC);
        write_u32(&mut buf, OPT_OFF + 16, 0x1000);
        write_u64(&mut buf, OPT_OFF + 24, 0x0000_0001_4000_0000);
        write_u32(&mut buf, OPT_OFF + 56, 0x8000);
        // Claim 16 RVAs even though opt_size only holds 2 data directories.
        write_u32(&mut buf, OPT_OFF + 108, 16);
        write_u32(&mut buf, OPT_OFF + 112, 0x1111);
        write_u32(&mut buf, OPT_OFF + 116, 0x22);
        write_u32(&mut buf, OPT_OFF + 120, 0x2222);
        write_u32(&mut buf, OPT_OFF + 124, 0x33);

        for (idx, sec) in sections.iter().enumerate() {
            let off = sec_table_off + idx * 40;
            let copy_len = sec.name.len().min(8);
            buf[off..off + copy_len].copy_from_slice(&sec.name[..copy_len]);
            write_u32(&mut buf, off + 8, sec.virtual_size);
            write_u32(&mut buf, off + 12, sec.virtual_address);
            write_u32(&mut buf, off + 16, sec.raw_size);
            write_u32(&mut buf, off + 20, sec.raw_offset);
        }

        let pe = open_pe_from_bytes(&buf).expect("valid PE32+ with fewer than 16 dirs should parse");
        assert_eq!(pe.data_dirs[0], DataDirectory { rva: 0x1111, size: 0x22 });
        assert_eq!(pe.data_dirs[1], DataDirectory { rva: 0x2222, size: 0x33 });
        for dir in &pe.data_dirs[2..] {
            assert_eq!(*dir, DataDirectory { rva: 0, size: 0 });
        }
    }

    #[test]
    fn read_helpers_reject_overflowing_offsets() {
        let buf = [0u8; 16];
        assert!(matches!(read_u16(&buf, usize::MAX), Err(HooksError::InvalidPe(_))));
        assert!(matches!(read_u16(&buf, usize::MAX - 1), Err(HooksError::InvalidPe(_))));
        assert!(matches!(read_u32(&buf, usize::MAX), Err(HooksError::InvalidPe(_))));
        assert!(matches!(read_u32(&buf, usize::MAX - 3), Err(HooksError::InvalidPe(_))));
        assert!(matches!(read_u64(&buf, usize::MAX), Err(HooksError::InvalidPe(_))));
        assert!(matches!(read_u64(&buf, usize::MAX - 7), Err(HooksError::InvalidPe(_))));
    }
}
