use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

use memmap2::Mmap;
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
    mmap: Mmap,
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
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_ALL)
            .open(path)?;
        let file_size = file.metadata()?.len();
        let mmap = unsafe { Mmap::map(&file)? };
        Self::parse(mmap, file_size)
    }

    fn parse(mmap: Mmap, file_size: u64) -> Result<Self, HooksError> {
        let bytes: &[u8] = &mmap;
        if bytes.len() < 0x100 {
            return Err(HooksError::InvalidPe("file too small".to_owned()));
        }
        if read_u16(bytes, 0)? != IMAGE_DOS_SIGNATURE {
            return Err(HooksError::InvalidPe("missing MZ signature".to_owned()));
        }
        let e_lfanew = read_u32(bytes, 0x3C)? as usize;
        if read_u32(bytes, e_lfanew)? != IMAGE_NT_SIGNATURE {
            return Err(HooksError::InvalidPe("missing PE signature".to_owned()));
        }
        let coff_off = e_lfanew + 4;
        let num_sections = read_u16(bytes, coff_off + 2)? as usize;
        let opt_size = read_u16(bytes, coff_off + 16)? as usize;
        let opt_off = coff_off + 20;
        if read_u16(bytes, opt_off)? != IMAGE_NT_OPTIONAL_HDR64_MAGIC {
            return Err(HooksError::InvalidPe("expected PE32+ image".to_owned()));
        }
        let entry_rva = read_u32(bytes, opt_off + 16)?;
        let image_base = read_u64(bytes, opt_off + 24)?;
        let size_of_image = read_u32(bytes, opt_off + 56)?;
        let dll_characteristics = read_u16(bytes, opt_off + 70)?;
        let num_rvas = read_u32(bytes, opt_off + 108)? as usize;

        let mut data_dirs = [DataDirectory { rva: 0, size: 0 }; 16];
        for (i, dir) in data_dirs.iter_mut().enumerate().take(num_rvas.min(16)) {
            let off = opt_off + 112 + i * 8;
            dir.rva = read_u32(bytes, off)?;
            dir.size = read_u32(bytes, off + 4)?;
        }

        let sec_table_off = opt_off + opt_size;
        let mut sections = Vec::with_capacity(num_sections);
        for i in 0..num_sections {
            let off = sec_table_off + i * 40;
            if off + 40 > bytes.len() {
                return Err(HooksError::InvalidPe("truncated section table".to_owned()));
            }
            let mut name = [0u8; 8];
            name.copy_from_slice(&bytes[off..off + 8]);
            sections.push(PeSection {
                name,
                virtual_size: read_u32(bytes, off + 8)?,
                virtual_address: read_u32(bytes, off + 12)?,
                raw_size: read_u32(bytes, off + 16)?,
                raw_offset: read_u32(bytes, off + 20)?,
                characteristics: read_u32(bytes, off + 36)?,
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
            mmap,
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
        &self.mmap
    }

    pub fn section_bytes(&self, sec: &PeSection) -> &[u8] {
        let start = sec.raw_offset as usize;
        let len = (sec.raw_size as usize).min(self.mmap.len().saturating_sub(start));
        &self.mmap[start..start + len]
    }

    pub fn text_bytes(&self) -> &[u8] {
        self.section_bytes(&self.text)
    }

    pub fn rdata_bytes(&self) -> &[u8] {
        self.section_bytes(&self.rdata)
    }

    pub fn rva_to_raw(&self, rva: u32) -> Option<usize> {
        if self.text.contains_rva(rva) {
            return self.text.rva_to_raw(rva);
        }
        if self.rdata.contains_rva(rva) {
            return self.rdata.rva_to_raw(rva);
        }
        if self.data.contains_rva(rva) {
            return self.data.rva_to_raw(rva);
        }
        for sec in &self.sections {
            if sec.contains_rva(rva) {
                return sec.rva_to_raw(rva);
            }
        }
        None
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
        let raw = self.rva_to_raw(rva)?;
        let end = raw.checked_add(len)?;
        self.mmap.get(raw..end)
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
        let bytes = self.mmap.get(off..off + 12)?;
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
        let Some(table_raw) = self.rva_to_raw(cfg.table_rva) else {
            return false;
        };
        let total = cfg.count.saturating_mul(cfg.entry_stride);
        let Some(table) = self.mmap.get(table_raw..table_raw.saturating_add(total)) else {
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
        while pos + 20 <= bytes.len() {
            let ilt_rva = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap());
            let name_rva = u32::from_le_bytes(bytes[pos + 12..pos + 16].try_into().unwrap());
            let iat_rva = u32::from_le_bytes(bytes[pos + 16..pos + 20].try_into().unwrap());
            if name_rva == 0 {
                break;
            }
            if let Some(dll) = self.read_cstr_rva(name_rva) {
                let thunk_rva = if ilt_rva != 0 { ilt_rva } else { iat_rva };
                if let Some(mut tpos) = self.rva_to_raw(thunk_rva) {
                    let mut idx = 0u32;
                    while tpos + 8 <= bytes.len() {
                        let thunk = u64::from_le_bytes(bytes[tpos..tpos + 8].try_into().unwrap());
                        if thunk == 0 {
                            break;
                        }
                        if (thunk >> 63) == 0 {
                            let hint_name_rva = (thunk & 0x7FFF_FFFF) as u32;
                            if let Some(fn_name) = self.read_cstr_rva(hint_name_rva + 2) {
                                out.push(ImportEntry {
                                    dll: dll.clone(),
                                    name: fn_name,
                                    iat_rva: iat_rva + idx * 8,
                                });
                            }
                        }
                        tpos += 8;
                        idx += 1;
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
        let raw = self.rva_to_raw(rva)?;
        let tail = self.mmap.get(raw..)?;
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
        let Some(reloc_start) = self.rva_to_raw(dir.rva) else {
            return (ptr_targets, loc_matches);
        };
        let bytes = self.raw_bytes();
        let reloc_end = (reloc_start + dir.size as usize).min(bytes.len());
        let rdata_va = self.rdata.virtual_address;
        let rdata_end = rdata_va.saturating_add(self.rdata.virtual_size);
        let rdata_raw = self.rdata.raw_offset as usize;
        let rdata_raw_end = rdata_raw + self.rdata.raw_size as usize;
        let text_va = self.text.virtual_address;
        let text_end = text_va.saturating_add(self.text.virtual_size);
        let img_base = self.image_base;
        let img_end = img_base.saturating_add(self.size_of_image as u64);

        let normalized_suffixes: Vec<Vec<u8>> = rs_suffixes
            .iter()
            .map(|s| s.replace('\\', "/").into_bytes())
            .collect();

        let mut pos = reloc_start;
        while pos + 8 <= reloc_end {
            let page_rva = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap());
            let block_size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
            if block_size < 8 || pos + block_size > reloc_end {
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
                let loc_rva = page_rva + (entry & 0x0FFF) as u32;
                if loc_rva < rdata_va || loc_rva >= rdata_end {
                    continue;
                }
                let raw = rdata_raw + (loc_rva - rdata_va) as usize;
                if raw + 8 > rdata_raw_end || raw + 8 > bytes.len() {
                    continue;
                }
                let target_va = u64::from_le_bytes(bytes[raw..raw + 8].try_into().unwrap());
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
                if raw + 24 > rdata_raw_end || raw + 24 > bytes.len() {
                    continue;
                }
                let path_len = u64::from_le_bytes(bytes[raw + 8..raw + 16].try_into().unwrap());
                if !(8..=320).contains(&path_len) {
                    continue;
                }
                let path_len_u = path_len as usize;
                let path_raw = rdata_raw + (target_rva - rdata_va) as usize;
                if path_raw + path_len_u > rdata_raw_end || path_raw + path_len_u > bytes.len() {
                    continue;
                }
                let path_bytes = &bytes[path_raw..path_raw + path_len_u];
                if path_bytes.len() >= 3 && &path_bytes[path_bytes.len() - 3..] == b".rs" {
                    let line = u32::from_le_bytes(bytes[raw + 16..raw + 20].try_into().unwrap());
                    let col = u32::from_le_bytes(bytes[raw + 20..raw + 24].try_into().unwrap());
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
            pos += block_size;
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
            if let Some(pos) = memchr::memmem::find(bytes, &sig) {
                if pos + 16 <= bytes.len() {
                    let ms = u32::from_le_bytes(bytes[pos + 8..pos + 12].try_into().unwrap());
                    let ls = u32::from_le_bytes(bytes[pos + 12..pos + 16].try_into().unwrap());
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
    let slice = bytes
        .get(off..off + 2)
        .ok_or_else(|| HooksError::InvalidPe("unexpected eof".to_owned()))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], off: usize) -> Result<u32, HooksError> {
    let slice = bytes
        .get(off..off + 4)
        .ok_or_else(|| HooksError::InvalidPe("unexpected eof".to_owned()))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64(bytes: &[u8], off: usize) -> Result<u64, HooksError> {
    let slice = bytes
        .get(off..off + 8)
        .ok_or_else(|| HooksError::InvalidPe("unexpected eof".to_owned()))?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}
