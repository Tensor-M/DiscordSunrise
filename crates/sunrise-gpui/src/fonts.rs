use parking_lot::RwLock;
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use sunrise_abi::FontFaceSpec;
use windows::Win32::Foundation::{BOOL, E_INVALIDARG, E_POINTER, FALSE, TRUE};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE, IDWriteFactory, IDWriteFontCollection, IDWriteFontCollectionLoader,
    IDWriteFontCollectionLoader_Impl, IDWriteFontFile, IDWriteFontFileEnumerator,
    IDWriteFontFileEnumerator_Impl, IDWriteFontFileLoader, IDWriteFontFileLoader_Impl,
    IDWriteFontFileStream, IDWriteFontFileStream_Impl,
};
use windows::core::{GUID, HRESULT, IUnknown, Interface, implement};

use crate::error::GpuiError;

pub type FnDWriteCreateFactory = unsafe extern "system" fn(
    DWRITE_FACTORY_TYPE,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

static ORIG_DWRITE_CREATE_FACTORY: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static GLOBAL_FONT_MANAGER: OnceLock<Arc<FontManager>> = OnceLock::new();

#[derive(Debug, Clone)]
pub struct RegisteredFont {
    pub key: u32,
    pub family: String,
    pub weight: u16,
    pub italic: bool,
    pub bytes: Arc<[u8]>,
}

#[derive(Default)]
struct FontStore {
    next_key: u32,
    fonts: Vec<RegisteredFont>,
    collection_generation: u32,
}

pub fn is_valid_sfnt_font(bytes: &[u8]) -> bool {
    if bytes.len() < 12 {
        return false;
    }
    matches!(
        &bytes[..4],
        [0x00, 0x01, 0x00, 0x00] | b"OTTO" | b"true" | b"ttcf"
    )
}

#[implement(IDWriteFontFileStream)]
struct MemoryFontFileStream {
    bytes: Arc<[u8]>,
}

impl IDWriteFontFileStream_Impl for MemoryFontFileStream_Impl {
    fn ReadFileFragment(
        &self,
        fragmentstart: *mut *mut c_void,
        fileoffset: u64,
        fragmentsize: u64,
        fragmentcontext: *mut *mut c_void,
    ) -> windows_core::Result<()> {
        if fragmentstart.is_null() || fragmentcontext.is_null() {
            return Err(E_POINTER.into());
        }
        let end = fileoffset
            .checked_add(fragmentsize)
            .ok_or_else(|| windows_core::Error::from(E_INVALIDARG))?;
        if end as usize > self.bytes.len() {
            return Err(E_INVALIDARG.into());
        }
        unsafe {
            *fragmentstart = self.bytes.as_ptr().add(fileoffset as usize) as *mut c_void;
            *fragmentcontext = std::ptr::null_mut();
        }
        Ok(())
    }

    fn ReleaseFileFragment(&self, _fragmentcontext: *mut c_void) {}

    fn GetFileSize(&self) -> windows_core::Result<u64> {
        Ok(self.bytes.len() as u64)
    }

    fn GetLastWriteTime(&self) -> windows_core::Result<u64> {
        Ok(0)
    }
}

#[implement(IDWriteFontFileLoader)]
struct MemoryFontFileLoader {
    store: Arc<RwLock<FontStore>>,
}

impl IDWriteFontFileLoader_Impl for MemoryFontFileLoader_Impl {
    fn CreateStreamFromKey(
        &self,
        fontfilereferencekey: *const c_void,
        fontfilereferencekeysize: u32,
    ) -> windows_core::Result<IDWriteFontFileStream> {
        if fontfilereferencekey.is_null() || fontfilereferencekeysize != 4 {
            return Err(E_INVALIDARG.into());
        }
        let key = unsafe { *(fontfilereferencekey as *const u32) };
        let guard = self.store.read();
        let font = guard
            .fonts
            .iter()
            .find(|f| f.key == key)
            .ok_or_else(|| windows_core::Error::from(E_INVALIDARG))?;
        let stream: IDWriteFontFileStream = MemoryFontFileStream {
            bytes: font.bytes.clone(),
        }
        .into();
        Ok(stream)
    }
}

#[implement(IDWriteFontFileEnumerator)]
struct MemoryFontFileEnumerator {
    factory: IDWriteFactory,
    file_loader: IDWriteFontFileLoader,
    keys: Vec<u32>,
    cursor: AtomicUsize,
}

impl IDWriteFontFileEnumerator_Impl for MemoryFontFileEnumerator_Impl {
    fn MoveNext(&self) -> windows_core::Result<BOOL> {
        let idx = self.cursor.fetch_add(1, Ordering::AcqRel);
        if idx < self.keys.len() {
            Ok(TRUE)
        } else {
            Ok(FALSE)
        }
    }

    fn GetCurrentFontFile(&self) -> windows_core::Result<IDWriteFontFile> {
        let cur = self.cursor.load(Ordering::Acquire);
        if cur == 0 || cur > self.keys.len() {
            return Err(E_INVALIDARG.into());
        }
        let key = self.keys[cur - 1];
        unsafe {
            self.factory.CreateCustomFontFileReference(
                &key as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
                &self.file_loader,
            )
        }
    }
}

#[implement(IDWriteFontCollectionLoader)]
struct MemoryFontCollectionLoader {
    store: Arc<RwLock<FontStore>>,
    file_loader: IDWriteFontFileLoader,
}

impl IDWriteFontCollectionLoader_Impl for MemoryFontCollectionLoader_Impl {
    fn CreateEnumeratorFromKey(
        &self,
        factory: Option<&IDWriteFactory>,
        _collectionkey: *const c_void,
        _collectionkeysize: u32,
    ) -> windows_core::Result<IDWriteFontFileEnumerator> {
        let factory = factory
            .ok_or_else(|| windows_core::Error::from(E_INVALIDARG))?
            .clone();
        let keys: Vec<u32> = self.store.read().fonts.iter().map(|f| f.key).collect();
        let enumerator: IDWriteFontFileEnumerator = MemoryFontFileEnumerator {
            factory,
            file_loader: self.file_loader.clone(),
            keys,
            cursor: AtomicUsize::new(0),
        }
        .into();
        Ok(enumerator)
    }
}

pub struct FontManager {
    store: Arc<RwLock<FontStore>>,
    file_loader: IDWriteFontFileLoader,
    collection_loader: IDWriteFontCollectionLoader,
    attached_factory: RwLock<Option<IDWriteFactory>>,
    active_collection: RwLock<Option<IDWriteFontCollection>>,
    generation_key: AtomicU32,
}

unsafe impl Send for FontManager {}
unsafe impl Sync for FontManager {}

impl Default for FontManager {
    fn default() -> Self {
        Self::new()
    }
}

impl FontManager {
    pub fn new() -> Self {
        let store = Arc::new(RwLock::new(FontStore {
            next_key: 1,
            fonts: Vec::new(),
            collection_generation: 0,
        }));
        let file_loader: IDWriteFontFileLoader = MemoryFontFileLoader {
            store: store.clone(),
        }
        .into();
        let collection_loader: IDWriteFontCollectionLoader = MemoryFontCollectionLoader {
            store: store.clone(),
            file_loader: file_loader.clone(),
        }
        .into();
        Self {
            store,
            file_loader,
            collection_loader,
            attached_factory: RwLock::new(None),
            active_collection: RwLock::new(None),
            generation_key: AtomicU32::new(1),
        }
    }

    pub fn register_font(&self, spec: &FontFaceSpec) -> Result<u32, GpuiError> {
        if !is_valid_sfnt_font(&spec.ttf_bytes) {
            return Err(GpuiError::DirectWrite(format!(
                "font '{}' is not valid TTF/OTF sfnt data",
                spec.family
            )));
        }
        let key = {
            let mut guard = self.store.write();
            let key = guard.next_key;
            guard.next_key = guard.next_key.wrapping_add(1).max(1);
            guard.collection_generation = guard.collection_generation.wrapping_add(1);
            guard.fonts.push(RegisteredFont {
                key,
                family: spec.family.clone(),
                weight: spec.weight,
                italic: spec.italic,
                bytes: spec.ttf_bytes.clone(),
            });
            key
        };
        let _ = self.rebuild_collection_if_attached();
        Ok(key)
    }

    pub fn replace_fonts(&self, specs: &[FontFaceSpec]) -> Result<usize, GpuiError> {
        let mut validated = Vec::with_capacity(specs.len());
        for spec in specs {
            if is_valid_sfnt_font(&spec.ttf_bytes) {
                validated.push(spec);
            }
        }
        let count = {
            let mut guard = self.store.write();
            guard.fonts.clear();
            for spec in &validated {
                let key = guard.next_key;
                guard.next_key = guard.next_key.wrapping_add(1).max(1);
                guard.fonts.push(RegisteredFont {
                    key,
                    family: spec.family.clone(),
                    weight: spec.weight,
                    italic: spec.italic,
                    bytes: spec.ttf_bytes.clone(),
                });
            }
            guard.collection_generation = guard.collection_generation.wrapping_add(1);
            guard.fonts.len()
        };
        let _ = self.rebuild_collection_if_attached();
        Ok(count)
    }

    pub fn registered_families(&self) -> Vec<String> {
        self.store
            .read()
            .fonts
            .iter()
            .map(|f| f.family.clone())
            .collect()
    }

    pub fn font_count(&self) -> usize {
        self.store.read().fonts.len()
    }

    pub fn attach_factory(&self, factory: IDWriteFactory) -> Result<(), GpuiError> {
        unsafe {
            factory
                .RegisterFontFileLoader(&self.file_loader)
                .map_err(|e| GpuiError::DirectWrite(e.to_string()))?;
            factory
                .RegisterFontCollectionLoader(&self.collection_loader)
                .map_err(|e| GpuiError::DirectWrite(e.to_string()))?;
        }
        *self.attached_factory.write() = Some(factory);
        self.rebuild_collection_if_attached()
    }

    pub fn rebuild_collection_if_attached(&self) -> Result<(), GpuiError> {
        let factory = self.attached_factory.read().clone();
        let Some(factory) = factory else {
            return Ok(());
        };
        if self.store.read().fonts.is_empty() {
            *self.active_collection.write() = None;
            return Ok(());
        }
        let key = self.generation_key.fetch_add(1, Ordering::AcqRel);
        let collection = unsafe {
            factory
                .CreateCustomFontCollection(
                    &self.collection_loader,
                    &key as *const u32 as *const c_void,
                    std::mem::size_of::<u32>() as u32,
                )
                .map_err(|e| GpuiError::DirectWrite(e.to_string()))?
        };
        *self.active_collection.write() = Some(collection);
        Ok(())
    }

    pub fn active_collection(&self) -> Option<IDWriteFontCollection> {
        self.active_collection.read().clone()
    }
}

pub fn register_global_font_manager(manager: Arc<FontManager>) {
    let _ = GLOBAL_FONT_MANAGER.set(manager);
}

pub fn install_dwrite_orig_ptr(orig: *mut c_void) {
    if !orig.is_null() {
        ORIG_DWRITE_CREATE_FACTORY.store(orig, Ordering::Release);
    }
}

pub fn dwrite_hook_target() -> *const c_void {
    sunrise_dwrite_create_factory as *const c_void
}

pub unsafe extern "system" fn sunrise_dwrite_create_factory(
    factory_type: DWRITE_FACTORY_TYPE,
    iid: *const GUID,
    out_factory: *mut *mut c_void,
) -> HRESULT {
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_dwrite_create_factory",
        {
        let orig_raw = ORIG_DWRITE_CREATE_FACTORY.load(Ordering::Acquire);
        if orig_raw.is_null() {
            return E_POINTER;
        }
        let orig: FnDWriteCreateFactory = unsafe { std::mem::transmute(orig_raw) };
        let hr = unsafe { orig(factory_type, iid, out_factory) };
        done.set(Some(hr));
        if hr.is_ok() && !out_factory.is_null() {
            let raw = unsafe { *out_factory };
            if !raw.is_null() {
                if let Some(manager) = GLOBAL_FONT_MANAGER.get() {
                    if let Some(unk) = unsafe { IUnknown::from_raw_borrowed(&raw) } {
                        if let Ok(factory) = unk.cast::<IDWriteFactory>() {
                            let _ = manager.attach_factory(factory);
                        }
                    }
                }
            }
        }
        hr
    },
        fallback => done.get().unwrap_or(E_POINTER)
    )
}
