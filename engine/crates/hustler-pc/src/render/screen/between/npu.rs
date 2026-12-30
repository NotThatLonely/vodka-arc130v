//! A network on the PC's NPU, for [`super`]: Windows' own ONNX Runtime with Intel's OpenVINO behind it.
//!
//! Both are packages Windows installs for its own features, and nothing of them is part of this program. Of the runtime's C interface
//! (`onnxruntime_c_api.h`, 1.22) only the places of a few functions in its table are used; they never change.
//!
//! shortcut: the packages carry a version in their names (8.1 and 1.8), so another Windows may have none of these; ship OpenVINO's own library
//! before this is for others.
use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Storage::Packaging::Appx::{GetPackagePathByFullName, GetPackagesByPackageFamily};

use super::super::super::xess::{export, load};

const RUNTIME: (&str, &str) = ("WindowsWorkload.WinMLShared.8.1_8wekyb3d8bbwe", "onnxruntime.dll");
const PROVIDER: (&str, &str) =
    ("WindowsWorkload.EP.Intel.OpenVINO.Framework.1.8_8wekyb3d8bbwe", r"ExecutionProvider\onnxruntime_providers_openvino_plugin.dll");

/// The version of the interface that is asked for, and where its table has what (`struct OrtApi`).
const VERSION: u32 = 22;
const GET_ERROR_MESSAGE: usize = 2;
const CREATE_ENV: usize = 3;
const CREATE_SESSION: usize = 7;
const RUN: usize = 9;
const CREATE_SESSION_OPTIONS: usize = 10;
const CREATE_TENSOR_WITH_DATA: usize = 49;
const CREATE_CPU_MEMORY_INFO: usize = 69;
const RELEASE_STATUS: usize = 93;
const RELEASE_VALUE: usize = 96;
const ADD_SESSION_CONFIG_ENTRY: usize = 130;
const REGISTER_PROVIDER_LIBRARY: usize = 301;
const GET_DEVICES: usize = 303;
const APPEND_PROVIDER: usize = 304;
const HARDWARE_TYPE: usize = 307;
const DEVICE_PROVIDER: usize = 312;
const DEVICE_HARDWARE: usize = 316;

const NAME: &CStr = c"OpenVINOExecutionProvider";
const WARNINGS: i32 = 2;
const FLOAT: i32 = 1;
const HALF: i32 = 10;
/// `OrtHardwareDeviceType_NPU`.
const NPU: i32 = 2;
/// An allocator of the runtime's device memory, and its usual kind.
const DEVICE_MEMORY: [i32; 2] = [0, 0];

type Handle = *mut c_void;

/// The table.
#[derive(Clone, Copy)]
struct Api(*const usize);

/// The function at a place of the table. Unsafe: the table has it there, and it takes these (the header).
macro_rules! f {
    ($api:expr, $place:expr, ($($of:ty),*) $(-> $gives:ty)?) => {
        std::mem::transmute::<usize, unsafe extern "system" fn($($of),*) $(-> $gives)?>($api.0.add($place).read())
    };
}

impl Api {
    /// What a call answered: nothing, or why not.
    fn went(self, what: &str, status: Handle) -> Result<(), String> {
        if status.is_null() {
            return Ok(());
        }
        // SAFETY: a status of the runtime's, read and given back once.
        unsafe {
            let why = CStr::from_ptr(f!(self, GET_ERROR_MESSAGE, (Handle) -> *const c_char)(status)).to_string_lossy().into_owned();
            f!(self, RELEASE_STATUS, (Handle))(status);
            Err(format!("{what}: {why}"))
        }
    }
}

/// The folder of a package that Windows has.
fn package(family: &str) -> Result<PathBuf, String> {
    let family_name: Vec<u16> = family.encode_utf16().chain([0]).collect();
    let (mut count, mut letters) = (0, 0);
    // SAFETY: questions with places as large as they are said to be: first how much there is, then all of it.
    unsafe {
        GetPackagesByPackageFamily(family_name.as_ptr(), &mut count, null_mut(), &mut letters, null_mut());
        if count == 0 {
            return Err(format!("Windows has no package {family}"));
        }
        let (mut names, mut text) = (vec![null_mut::<u16>(); count as usize], vec![0u16; letters as usize]);
        let code = GetPackagesByPackageFamily(family_name.as_ptr(), &mut count, names.as_mut_ptr(), &mut letters, text.as_mut_ptr());
        if code != 0 {
            return Err(format!("the package {family}: error {code}"));
        }
        let (mut path, mut length) = ([0u16; 512], 512);
        // (The newest comes last.)
        let code = GetPackagePathByFullName(names[count as usize - 1], &mut length, path.as_mut_ptr());
        if code != 0 {
            return Err(format!("the folder of the package {family}: error {code}"));
        }
        Ok(PathBuf::from(String::from_utf16_lossy(&path[..(length as usize).saturating_sub(1)])))
    }
}

fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// A network with two pictures in, and a flow and a mask out (`scripts/npu-fg/make-model.py`). It lasts as long as the process.
pub(super) struct Network {
    api: Api,
    session: Handle,
    memory: Handle,
}

// SAFETY: the runtime's objects belong to no thread, and a session may be run by any.
unsafe impl Send for Network {}

impl Network {
    /// Compiles it for the NPU, which takes seconds.
    pub(super) fn open(model: &Path) -> Result<Network, String> {
        if !model.is_file() {
            return Err(format!("there is no {}", model.display()));
        }
        let runtime = load(&package(RUNTIME.0)?.join(RUNTIME.1))?;
        let provider = wide(&package(PROVIDER.0)?.join(PROVIDER.1));
        let model = wide(model);
        let (mut env, mut options, mut session, mut memory): (Handle, Handle, Handle, Handle) = (null_mut(), null_mut(), null_mut(), null_mut());
        // SAFETY: the runtime's functions as its header has them, with names that end and places for the answers.
        unsafe {
            let base = std::mem::transmute::<usize, unsafe extern "system" fn() -> *const usize>(export(runtime, c"OrtGetApiBase")?)();
            let table = std::mem::transmute::<usize, unsafe extern "system" fn(u32) -> *const usize>(base.read())(VERSION);
            if table.is_null() {
                return Err(format!("the runtime does not know version {VERSION} of its interface"));
            }
            let api = Api(table);
            api.went("the runtime", f!(api, CREATE_ENV, (i32, *const c_char, *mut Handle) -> Handle)(WARNINGS, c"vodka".as_ptr(), &mut env))?;
            api.went(
                "OpenVINO",
                f!(api, REGISTER_PROVIDER_LIBRARY, (Handle, *const c_char, *const u16) -> Handle)(env, NAME.as_ptr(), provider.as_ptr()),
            )?;
            let (mut devices, mut count): (*const Handle, usize) = (null(), 0);
            api.went("the devices", f!(api, GET_DEVICES, (Handle, *mut *const Handle, *mut usize) -> Handle)(env, &mut devices, &mut count))?;
            let is_npu = |&device: &Handle| {
                let hardware = f!(api, DEVICE_HARDWARE, (Handle) -> Handle)(device);
                let provider = CStr::from_ptr(f!(api, DEVICE_PROVIDER, (Handle) -> *const c_char)(device));
                f!(api, HARDWARE_TYPE, (Handle) -> i32)(hardware) == NPU && provider == NAME
            };
            let npu = (0..count).map(|i| devices.add(i).read()).find(is_npu).ok_or("this PC has no NPU that OpenVINO knows")?;
            api.went("options", f!(api, CREATE_SESSION_OPTIONS, (*mut Handle) -> Handle)(&mut options))?;
            // (All of it on the NPU, or nothing.)
            let (key, yes) = (c"session.disable_cpu_ep_fallback".as_ptr(), c"1".as_ptr());
            api.went("options", f!(api, ADD_SESSION_CONFIG_ENTRY, (Handle, *const c_char, *const c_char) -> Handle)(options, key, yes))?;
            type Texts = *const *const c_char;
            let append = f!(api, APPEND_PROVIDER, (Handle, Handle, *const Handle, usize, Texts, Texts, usize) -> Handle);
            api.went("the NPU", append(options, env, &npu, 1, null(), null(), 0))?;
            api.went(
                "the network",
                f!(api, CREATE_SESSION, (Handle, *const u16, Handle, *mut Handle) -> Handle)(env, model.as_ptr(), options, &mut session),
            )?;
            let [allocator, kind] = DEVICE_MEMORY;
            api.went("memory", f!(api, CREATE_CPU_MEMORY_INFO, (i32, i32, *mut Handle) -> Handle)(allocator, kind, &mut memory))?;
            Ok(Network { api, session, memory })
        }
    }

    /// Its answer for two pictures of `width` x `height`, and waits for it.
    ///
    /// # Safety
    /// The pictures are three planes of floats, the flow has four halves for each texel, the mask one; nobody else touches them meanwhile.
    pub(super) unsafe fn run(&self, [width, height]: [u32; 2], pictures: [*const f32; 2], flow: *mut u16, mask: *mut u16) -> Result<(), String> {
        let (w, h) = (i64::from(width), i64::from(height));
        let texels = width as usize * height as usize;
        let tensors: [(Handle, usize, [i64; 4], i32); 4] = [
            (pictures[0].cast_mut().cast(), 12 * texels, [1, 3, h, w], FLOAT),
            (pictures[1].cast_mut().cast(), 12 * texels, [1, 3, h, w], FLOAT),
            (flow.cast(), 8 * texels, [1, h, w, 4], HALF),
            (mask.cast(), 2 * texels, [1, 1, h, w], HALF),
        ];
        let api = self.api;
        let mut values: [Handle; 4] = [null_mut(); 4];
        // SAFETY: as in [`Self::open`]; the memory is the caller's, and what stands for it goes again below.
        unsafe {
            let make = f!(api, CREATE_TENSOR_WITH_DATA, (Handle, Handle, usize, *const i64, usize, i32, *mut Handle) -> Handle);
            let made = tensors.iter().zip(&mut values).try_for_each(|((at, bytes, shape, kind), value)| {
                api.went("a tensor", make(self.memory, *at, *bytes, shape.as_ptr(), 4, *kind, value))
            });
            let done = made.and_then(|()| {
                let (takes, gives) = ([c"before".as_ptr(), c"after".as_ptr()], [c"flow".as_ptr(), c"mask".as_ptr()]);
                type Names = *const *const c_char;
                let run = f!(api, RUN, (Handle, Handle, Names, *const Handle, usize, Names, usize, *mut Handle) -> Handle);
                let status = run(self.session, null_mut(), takes.as_ptr(), values.as_ptr(), 2, gives.as_ptr(), 2, values[2..].as_mut_ptr());
                api.went("the NPU", status)
            });
            values.into_iter().filter(|v| !v.is_null()).for_each(|v| f!(api, RELEASE_VALUE, (Handle))(v));
            done
        }
    }
}
