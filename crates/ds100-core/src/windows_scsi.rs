//! Cross-platform ATK-DSO drive discovery, hardware identity verification, and SCSI pass-through transport
//! (Windows SPTI, Linux SG_IO + sysfs, and macOS /Volumes discovery).

use crate::protocol::{ProtocolError, HEADER_SIZE, MAX_PAYLOAD};
use crate::transport::Transport;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceIdentity {
    pub drive: String,
    pub index: u32,
    pub device_id: String,
    pub model: String,
    pub pnp_device_id: String,
    pub usb_device_id: String,
}

#[cfg(any(windows, target_os = "linux"))]
fn validate_and_calc_transfer_len(cdb: &[u8; 16]) -> Result<usize, ProtocolError> {
    let opcode = cdb[0];
    let command = cdb[1];
    let version = cdb[2];
    let flags = cdb[3];
    let arg0 = u16::from_le_bytes([cdb[8], cdb[9]]);
    let arg1 = u16::from_le_bytes([cdb[10], cdb[11]]);
    let arg2 = u16::from_le_bytes([cdb[12], cdb[13]]);
    let arg3 = u16::from_le_bytes([cdb[14], cdb[15]]);
    if opcode != 0xC0 || !(1..=10).contains(&command) || version != 1 || flags != 0 {
        return Err(ProtocolError::Transport(
            "The transport rejected a command outside the remote protocol.".into(),
        ));
    }
    let transfer_len = if command == 7 && (1..=4076).contains(&arg0) && (arg1 | arg2 | arg3) == 0 {
        HEADER_SIZE + arg0 as usize
    } else if command == 3 || command == 9 || command == 10 {
        4096
    } else {
        MAX_PAYLOAD + HEADER_SIZE
    };
    Ok(transfer_len)
}

#[cfg(windows)]
#[repr(C)]
pub struct ScsiPassThroughDirect {
    pub length: u16,
    pub scsi_status: u8,
    pub path_id: u8,
    pub target_id: u8,
    pub lun: u8,
    pub cdb_length: u8,
    pub sense_info_length: u8,
    pub data_in: u8,
    pub data_transfer_length: u32,
    pub time_out_value: u32,
    pub data_buffer: *mut std::ffi::c_void,
    pub sense_info_offset: u32,
    pub cdb: [u8; 16],
}

#[cfg(windows)]
#[repr(C)]
pub struct ScsiPacket {
    pub request: ScsiPassThroughDirect,
    pub padding: u32,
    pub sense: [u8; 32],
}

#[cfg(windows)]
#[repr(C)]
struct StorageDeviceNumber {
    device_type: u32,
    device_number: u32,
    partition_number: u32,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy)]
struct DiskExtent {
    disk_number: u32,
    _pad: u32,
    starting_offset: i64,
    extent_length: i64,
}

#[cfg(windows)]
#[repr(C)]
struct VolumeDiskExtents {
    number_of_disk_extents: u32,
    _pad: u32,
    extents: [DiskExtent; 2],
}

#[cfg(windows)]
#[repr(C)]
struct DiskGeometry {
    cylinders: i64,
    media_type: u32,
    tracks_per_cylinder: u32,
    sectors_per_track: u32,
    bytes_per_sector: u32,
}

#[cfg(windows)]
#[repr(C)]
struct DiskGeometryEx {
    geometry: DiskGeometry,
    disk_size: i64,
    data: [u8; 256],
}

#[cfg(windows)]
#[repr(C)]
struct SpDevinfoData {
    cb_size: u32,
    class_guid: Guid,
    dev_inst: u32,
    reserved: usize,
}

#[cfg(windows)]
#[repr(C)]
struct SpDeviceInterfaceData {
    cb_size: u32,
    interface_class_guid: Guid,
    flags: u32,
    reserved: usize,
}

pub fn normalize_drive_name(root: &str) -> Result<String, ProtocolError> {
    let trimmed = root.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || (bytes.len() == 3 && (bytes[2] == b'\\' || bytes[2] == b'/')))
    {
        Ok(format!("{}:", (bytes[0] as char).to_ascii_uppercase()))
    } else {
        Err(ProtocolError::Transport(
            "Select a Windows drive root, such as E:/.".into(),
        ))
    }
}

#[cfg(windows)]
mod platform_impl {
    use super::*;
    use regex::Regex;
    use std::ffi::{c_void, CString};

    const MODEL: &str = "ATK DSO100 USB Device";
    const SERIAL: &str = "ATK-DSO-V1.0.0";
    const DISK_SIZE: u64 = 16_777_216;
    const INVALID_HANDLE_VALUE: isize = -1;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const DRIVE_REMOVABLE: u32 = 2;
    const IOCTL_STORAGE_GET_DEVICE_NUMBER: u32 = 0x002D_1080;
    const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
    const IOCTL_DISK_GET_DRIVE_GEOMETRY_EX: u32 = 0x0007_00A0;
    const IOCTL_SCSI_PASS_THROUGH_DIRECT: u32 = 0x0004_D014;
    const ERROR_MORE_DATA: u32 = 234;
    const ERROR_NO_MORE_ITEMS: u32 = 259;
    const DIGCF_PRESENT: u32 = 0x0000_0002;
    const DIGCF_DEVICEINTERFACE: u32 = 0x0000_0010;
    const SPDRP_DEVICEDESC: u32 = 0x0000_0000;
    const SPDRP_FRIENDLYNAME: u32 = 0x0000_000C;

    const GUID_DEVINTERFACE_DISK: Guid = Guid {
        data1: 0x53f5_6307,
        data2: 0xb6bf,
        data3: 0x11d0,
        data4: [0x94, 0xf2, 0x00, 0xa0, 0xc9, 0x1e, 0xfb, 0x8b],
    };

    type Handle = isize;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetLogicalDrives() -> u32;
        fn GetDriveTypeW(root_path_name: *const u16) -> u32;
        fn GetVolumeInformationW(
            root_path_name: *const u16,
            volume_name_buffer: *mut u16,
            volume_name_size: u32,
            volume_serial_number: *mut u32,
            maximum_component_length: *mut u32,
            file_system_flags: *mut u32,
            file_system_name_buffer: *mut u16,
            file_system_name_size: u32,
        ) -> i32;
        fn CreateFileW(
            file_name: *const u16,
            desired_access: u32,
            share_mode: u32,
            security_attributes: *const c_void,
            creation_disposition: u32,
            flags_and_attributes: u32,
            template_file: Handle,
        ) -> Handle;
        fn DeviceIoControl(
            device: Handle,
            io_control_code: u32,
            in_buffer: *mut c_void,
            in_buffer_size: u32,
            out_buffer: *mut c_void,
            out_buffer_size: u32,
            bytes_returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn CloseHandle(object: Handle) -> i32;
        fn GetLastError() -> u32;
        fn LoadLibraryW(lib_file_name: *const u16) -> isize;
        fn FreeLibrary(lib_module: isize) -> i32;
        fn GetProcAddress(module: isize, proc_name: *const i8) -> *const c_void;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn wide_slice_to_string(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    fn is_atk_volume(drive: &str) -> bool {
        let root = format!("{drive}\\");
        let wide_root = to_wide(&root);
        // Check drive type before touching volume metadata so fixed and network shares are skipped in O(1).
        if unsafe { GetDriveTypeW(wide_root.as_ptr()) } != DRIVE_REMOVABLE {
            return false;
        }
        let mut label = [0u16; 261];
        let ok = unsafe {
            GetVolumeInformationW(
                wide_root.as_ptr(),
                label.as_mut_ptr(),
                label.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        };
        ok != 0 && wide_slice_to_string(&label) == "ATK-DSO"
    }

    pub fn find_atk_drives() -> Vec<String> {
        let mask = unsafe { GetLogicalDrives() };
        let mut out = Vec::new();
        for idx in 0..26u32 {
            if (mask & (1 << idx)) == 0 {
                continue;
            }
            let letter = (b'A' + idx as u8) as char;
            let drive = format!("{letter}:");
            if is_atk_volume(&drive) {
                out.push(format!("{drive}\\"));
            }
        }
        out
    }

    fn query_storage_device_number(handle: Handle) -> Result<StorageDeviceNumber, ProtocolError> {
        let mut dev_num = StorageDeviceNumber {
            device_type: 0,
            device_number: 0,
            partition_number: 0,
        };
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_STORAGE_GET_DEVICE_NUMBER,
                std::ptr::null_mut(),
                0,
                (&mut dev_num as *mut StorageDeviceNumber).cast(),
                std::mem::size_of::<StorageDeviceNumber>() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || returned as usize != std::mem::size_of::<StorageDeviceNumber>() {
            let err = unsafe { GetLastError() };
            return Err(ProtocolError::Transport(format!(
                "Cannot read storage device number (Win32 {err})."
            )));
        }
        Ok(dev_num)
    }

    fn query_single_volume_disk_index(drive: &str) -> Result<u32, ProtocolError> {
        let vol_path = to_wide(&format!(r"\\.\{drive}"));
        let handle = unsafe {
            CreateFileW(
                vol_path.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                0,
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle == 0 {
            let err = unsafe { GetLastError() };
            return Err(ProtocolError::Transport(format!(
                "Cannot inspect the selected volume's hardware identity (Win32 {err})."
            )));
        }

        let res = (|| -> Result<u32, ProtocolError> {
            let dev_num = query_storage_device_number(handle)?;
            if dev_num.device_type != 7 {
                return Err(ProtocolError::Transport(
                    "The selected volume is not a physical disk volume.".into(),
                ));
            }
            let mut extents = VolumeDiskExtents {
                number_of_disk_extents: 0,
                _pad: 0,
                extents: [DiskExtent {
                    disk_number: 0,
                    _pad: 0,
                    starting_offset: 0,
                    extent_length: 0,
                }; 2],
            };
            let mut returned = 0u32;
            let ok = unsafe {
                DeviceIoControl(
                    handle,
                    IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                    std::ptr::null_mut(),
                    0,
                    (&mut extents as *mut VolumeDiskExtents).cast(),
                    std::mem::size_of::<VolumeDiskExtents>() as u32,
                    &mut returned,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                if err == ERROR_MORE_DATA {
                    return Err(ProtocolError::Transport(
                        "The selected volume must map to exactly one physical disk.".into(),
                    ));
                }
                return Err(ProtocolError::Transport(format!(
                    "Cannot query volume disk extents (Win32 {err})."
                )));
            }
            if extents.number_of_disk_extents != 1
                || extents.extents[0].disk_number != dev_num.device_number
            {
                return Err(ProtocolError::Transport(
                    "The selected volume must map to exactly one physical disk.".into(),
                ));
            }
            Ok(dev_num.device_number)
        })();

        unsafe {
            CloseHandle(handle);
        }
        res
    }

    fn read_cfgmgr_device_id(
        get_size: unsafe extern "system" fn(*mut u32, u32, u32) -> u32,
        get_id: unsafe extern "system" fn(u32, *mut u16, u32, u32) -> u32,
        node: u32,
        context: &str,
    ) -> Result<String, ProtocolError> {
        let mut sz = 0u32;
        let st = unsafe { get_size(&mut sz, node, 0) };
        if st != 0 {
            return Err(ProtocolError::Transport(format!(
                "Windows could not read {context} ID size (ConfigMgr {st:#x})."
            )));
        }
        let mut buf = vec![0u16; sz as usize + 1];
        let st = unsafe { get_id(node, buf.as_mut_ptr(), buf.len() as u32, 0) };
        if st != 0 {
            return Err(ProtocolError::Transport(format!(
                "Windows could not read {context} ID (ConfigMgr {st:#x})."
            )));
        }
        Ok(wide_slice_to_string(&buf))
    }

    fn read_pnp_and_usb_parent(dev_inst: u32) -> Result<(String, String), ProtocolError> {
        type CmGetParent = unsafe extern "system" fn(*mut u32, u32, u32) -> u32;
        type CmGetDeviceIdSize = unsafe extern "system" fn(*mut u32, u32, u32) -> u32;
        type CmGetDeviceIdW = unsafe extern "system" fn(u32, *mut u16, u32, u32) -> u32;

        let lib_name = to_wide("cfgmgr32.dll");
        let module = unsafe { LoadLibraryW(lib_name.as_ptr()) };
        if module == 0 {
            return Err(ProtocolError::Transport(
                "Failed to load cfgmgr32.dll for USB identity check.".into(),
            ));
        }

        let res = (|| -> Result<(String, String), ProtocolError> {
            unsafe {
                let parent_name = CString::new("CM_Get_Parent").unwrap();
                let size_name = CString::new("CM_Get_Device_ID_Size").unwrap();
                let id_name = CString::new("CM_Get_Device_IDW").unwrap();
                let parent_ptr = GetProcAddress(module, parent_name.as_ptr());
                let size_ptr = GetProcAddress(module, size_name.as_ptr());
                let id_ptr = GetProcAddress(module, id_name.as_ptr());
                if parent_ptr.is_null() || size_ptr.is_null() || id_ptr.is_null() {
                    return Err(ProtocolError::Transport(
                        "Missing ConfigMgr entry points in cfgmgr32.dll.".into(),
                    ));
                }
                let get_parent: CmGetParent = std::mem::transmute(parent_ptr);
                let get_size: CmGetDeviceIdSize = std::mem::transmute(size_ptr);
                let get_id: CmGetDeviceIdW = std::mem::transmute(id_ptr);

                let pnp_id = read_cfgmgr_device_id(get_size, get_id, dev_inst, "disk device")?;
                let mut node = dev_inst;
                for _ in 0..5 {
                    let mut parent = 0u32;
                    let st = get_parent(&mut parent, node, 0);
                    if st != 0 {
                        return Err(ProtocolError::Transport(format!(
                            "Windows could not read the selected disk's USB parent (ConfigMgr {st:#x})."
                        )));
                    }
                    let id = read_cfgmgr_device_id(get_size, get_id, parent, "USB parent")?;
                    if id.to_ascii_uppercase().starts_with("USB\\VID_") {
                        return Ok((pnp_id, id));
                    }
                    node = parent;
                }
                Ok((pnp_id, String::new()))
            }
        })();

        unsafe {
            FreeLibrary(module);
        }
        res
    }

    struct NativeDiskMatch {
        model: String,
        size_bytes: u64,
        dev_inst: u32,
    }

    fn query_disk_via_setupapi(disk_index: u32) -> Result<NativeDiskMatch, ProtocolError> {
        type SetupDiGetClassDevsW =
            unsafe extern "system" fn(*const Guid, *const u16, isize, u32) -> isize;
        type SetupDiEnumDeviceInterfaces = unsafe extern "system" fn(
            isize,
            *mut SpDevinfoData,
            *const Guid,
            u32,
            *mut SpDeviceInterfaceData,
        ) -> i32;
        type SetupDiGetDeviceInterfaceDetailW = unsafe extern "system" fn(
            isize,
            *mut SpDeviceInterfaceData,
            *mut c_void,
            u32,
            *mut u32,
            *mut SpDevinfoData,
        ) -> i32;
        type SetupDiGetDeviceRegistryPropertyW = unsafe extern "system" fn(
            isize,
            *mut SpDevinfoData,
            u32,
            *mut u32,
            *mut u8,
            u32,
            *mut u32,
        ) -> i32;
        type SetupDiDestroyDeviceInfoList = unsafe extern "system" fn(isize) -> i32;

        let lib_name = to_wide("setupapi.dll");
        let module = unsafe { LoadLibraryW(lib_name.as_ptr()) };
        if module == 0 {
            return Err(ProtocolError::Transport(
                "Failed to load setupapi.dll for disk identity check.".into(),
            ));
        }

        let res = (|| -> Result<NativeDiskMatch, ProtocolError> {
            unsafe {
                let get_devs_name = CString::new("SetupDiGetClassDevsW").unwrap();
                let enum_iface_name = CString::new("SetupDiEnumDeviceInterfaces").unwrap();
                let get_detail_name = CString::new("SetupDiGetDeviceInterfaceDetailW").unwrap();
                let get_prop_name = CString::new("SetupDiGetDeviceRegistryPropertyW").unwrap();
                let destroy_name = CString::new("SetupDiDestroyDeviceInfoList").unwrap();

                let get_devs_ptr = GetProcAddress(module, get_devs_name.as_ptr());
                let enum_iface_ptr = GetProcAddress(module, enum_iface_name.as_ptr());
                let get_detail_ptr = GetProcAddress(module, get_detail_name.as_ptr());
                let get_prop_ptr = GetProcAddress(module, get_prop_name.as_ptr());
                let destroy_ptr = GetProcAddress(module, destroy_name.as_ptr());

                if get_devs_ptr.is_null()
                    || enum_iface_ptr.is_null()
                    || get_detail_ptr.is_null()
                    || get_prop_ptr.is_null()
                    || destroy_ptr.is_null()
                {
                    return Err(ProtocolError::Transport(
                        "Missing SetupAPI entry points in setupapi.dll.".into(),
                    ));
                }

                let get_class_devs: SetupDiGetClassDevsW = std::mem::transmute(get_devs_ptr);
                let enum_interfaces: SetupDiEnumDeviceInterfaces =
                    std::mem::transmute(enum_iface_ptr);
                let get_detail: SetupDiGetDeviceInterfaceDetailW =
                    std::mem::transmute(get_detail_ptr);
                let get_prop: SetupDiGetDeviceRegistryPropertyW =
                    std::mem::transmute(get_prop_ptr);
                let destroy_list: SetupDiDestroyDeviceInfoList = std::mem::transmute(destroy_ptr);

                let hdevinfo = get_class_devs(
                    &GUID_DEVINTERFACE_DISK,
                    std::ptr::null(),
                    0,
                    DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
                );
                if hdevinfo == INVALID_HANDLE_VALUE || hdevinfo == 0 {
                    let err = GetLastError();
                    return Err(ProtocolError::Transport(format!(
                        "Cannot enumerate disk interfaces (Win32 {err})."
                    )));
                }

                let find_res = (|| -> Result<NativeDiskMatch, ProtocolError> {
                    let mut member_idx = 0u32;
                    loop {
                        let mut iface_data = SpDeviceInterfaceData {
                            cb_size: std::mem::size_of::<SpDeviceInterfaceData>() as u32,
                            interface_class_guid: Guid {
                                data1: 0,
                                data2: 0,
                                data3: 0,
                                data4: [0; 8],
                            },
                            flags: 0,
                            reserved: 0,
                        };
                        let ok = enum_interfaces(
                            hdevinfo,
                            std::ptr::null_mut(),
                            &GUID_DEVINTERFACE_DISK,
                            member_idx,
                            &mut iface_data,
                        );
                        member_idx += 1;
                        if ok == 0 {
                            let err = GetLastError();
                            if err == ERROR_NO_MORE_ITEMS {
                                break;
                            }
                            return Err(ProtocolError::Transport(format!(
                                "Disk interface enumeration failed (Win32 {err})."
                            )));
                        }

                        let mut required_bytes = 0u32;
                        let _ = get_detail(
                            hdevinfo,
                            &mut iface_data,
                            std::ptr::null_mut(),
                            0,
                            &mut required_bytes,
                            std::ptr::null_mut(),
                        );
                        if required_bytes < 8 {
                            continue;
                        }

                        // Buffer is 4-byte aligned via Vec<u32>. cbSize is 8 on 64-bit, 6 on 32-bit;
                        // WCHAR DevicePath[] starts at byte offset 4 in SP_DEVICE_INTERFACE_DETAIL_DATA_W.
                        let mut detail_words = vec![0u32; (required_bytes as usize).div_ceil(4)];
                        #[cfg(target_pointer_width = "64")]
                        {
                            detail_words[0] = 8;
                        }
                        #[cfg(target_pointer_width = "32")]
                        {
                            detail_words[0] = 6;
                        }
                        let mut dev_info = SpDevinfoData {
                            cb_size: std::mem::size_of::<SpDevinfoData>() as u32,
                            class_guid: Guid {
                                data1: 0,
                                data2: 0,
                                data3: 0,
                                data4: [0; 8],
                            },
                            dev_inst: 0,
                            reserved: 0,
                        };
                        let ok = get_detail(
                            hdevinfo,
                            &mut iface_data,
                            detail_words.as_mut_ptr().cast(),
                            required_bytes,
                            std::ptr::null_mut(),
                            &mut dev_info,
                        );
                        if ok == 0 {
                            continue;
                        }

                        let device_path_ptr =
                            (detail_words.as_ptr() as *const u8).add(4) as *const u16;
                        let disk_handle = CreateFileW(
                            device_path_ptr,
                            0,
                            FILE_SHARE_READ | FILE_SHARE_WRITE,
                            std::ptr::null(),
                            OPEN_EXISTING,
                            0,
                            0,
                        );
                        if disk_handle == INVALID_HANDLE_VALUE || disk_handle == 0 {
                            continue;
                        }

                        let matched = (|| -> Option<u64> {
                            let num = query_storage_device_number(disk_handle).ok()?;
                            if num.device_type != 7 || num.device_number != disk_index {
                                return None;
                            }
                            let mut geom = DiskGeometryEx {
                                geometry: DiskGeometry {
                                    cylinders: 0,
                                    media_type: 0,
                                    tracks_per_cylinder: 0,
                                    sectors_per_track: 0,
                                    bytes_per_sector: 0,
                                },
                                disk_size: 0,
                                data: [0; 256],
                            };
                            let mut returned = 0u32;
                            let ok = DeviceIoControl(
                                disk_handle,
                                IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
                                std::ptr::null_mut(),
                                0,
                                (&mut geom as *mut DiskGeometryEx).cast(),
                                std::mem::size_of::<DiskGeometryEx>() as u32,
                                &mut returned,
                                std::ptr::null_mut(),
                            );
                            if ok == 0 || geom.disk_size < 0 {
                                return None;
                            }
                            Some(geom.disk_size as u64)
                        })();
                        CloseHandle(disk_handle);

                        let Some(size_bytes) = matched else {
                            continue;
                        };

                        let mut read_prop_string = |prop: u32| -> String {
                            let mut reg_type = 0u32;
                            let mut needed = 0u32;
                            let _ = get_prop(
                                hdevinfo,
                                &mut dev_info,
                                prop,
                                &mut reg_type,
                                std::ptr::null_mut(),
                                0,
                                &mut needed,
                            );
                            if needed < 2 {
                                return String::new();
                            }
                            let mut buf = vec![0u16; (needed as usize).div_ceil(2)];
                            let ok = get_prop(
                                hdevinfo,
                                &mut dev_info,
                                prop,
                                &mut reg_type,
                                buf.as_mut_ptr().cast(),
                                (buf.len() * 2) as u32,
                                std::ptr::null_mut(),
                            );
                            if ok == 0 {
                                return String::new();
                            }
                            wide_slice_to_string(&buf)
                        };

                        let mut model = read_prop_string(SPDRP_FRIENDLYNAME);
                        if model.is_empty() {
                            model = read_prop_string(SPDRP_DEVICEDESC);
                        }
                        return Ok(NativeDiskMatch {
                            model,
                            size_bytes,
                            dev_inst: dev_info.dev_inst,
                        });
                    }
                    Err(ProtocolError::Transport(
                        "The physical disk does not map to the selected volume.".into(),
                    ))
                })();

                destroy_list(hdevinfo);
                find_res
            }
        })();

        unsafe {
            FreeLibrary(module);
        }
        res
    }

    pub fn verify_device_identity(root: &str) -> Result<DeviceIdentity, ProtocolError> {
        let drive = normalize_drive_name(root)?;
        let index = query_single_volume_disk_index(&drive)?;
        let device_id = format!(r"\\.\PHYSICALDRIVE{index}");
        let disk = query_disk_via_setupapi(index)?;

        if disk.model != MODEL {
            return Err(ProtocolError::Transport(
                "The disk model does not match the supported DS100.".into(),
            ));
        }
        if disk.size_bytes != DISK_SIZE {
            return Err(ProtocolError::Transport(
                "The physical disk size does not match the supported 16 MiB DS100.".into(),
            ));
        }

        let (pnp, usb) = read_pnp_and_usb_parent(disk.dev_inst)?;
        let stor_re = Regex::new(r"(?i)^USBSTOR\\DISK&[^\\]+\\([^\\]+)$").unwrap();
        let stor_cap = stor_re.captures(&pnp).ok_or_else(|| {
            ProtocolError::Transport("The disk PnP identity is not a USB storage device.".into())
        })?;
        let stor_ser = stor_cap[1].to_ascii_uppercase();
        if stor_ser != SERIAL && stor_ser != format!("{SERIAL}&0") {
            return Err(ProtocolError::Transport(
                "The disk serial does not match the supported DS100.".into(),
            ));
        }

        let usb_re =
            Regex::new(r"(?i)^USB\\VID_([0-9A-F]{4})&PID_([0-9A-F]{4})\\([^\\]+)$").unwrap();
        let usb_cap = usb_re.captures(&usb).ok_or_else(|| {
            ProtocolError::Transport(
                "The disk's USB parent does not have the supported VID 28E9 and PID 028F.".into(),
            )
        })?;
        if (
            usb_cap[1].to_ascii_uppercase().as_str(),
            usb_cap[2].to_ascii_uppercase().as_str(),
        ) != ("28E9", "028F")
        {
            return Err(ProtocolError::Transport(
                "The disk's USB parent does not have the supported VID 28E9 and PID 028F.".into(),
            ));
        }
        if usb_cap[3].to_ascii_uppercase() != SERIAL {
            return Err(ProtocolError::Transport(
                "The USB serial does not match the supported DS100.".into(),
            ));
        }
        Ok(DeviceIdentity {
            drive,
            index,
            device_id,
            model: disk.model,
            pnp_device_id: pnp,
            usb_device_id: usb,
        })
    }

    pub struct ScsiTransport {
        pub identity: DeviceIdentity,
        handle: Option<Handle>,
        timeout_seconds: u32,
    }

    impl ScsiTransport {
        pub fn open(root: &str, timeout_seconds: u32) -> Result<Self, ProtocolError> {
            if !(1..=30).contains(&timeout_seconds) {
                return Err(ProtocolError::Transport(
                    "The SCSI timeout must be from 1 to 30 seconds.".into(),
                ));
            }
            let drive = normalize_drive_name(root)?;
            if !is_atk_volume(&drive) {
                return Err(ProtocolError::Transport(
                    "The selected volume is not labeled ATK-DSO.".into(),
                ));
            }
            let identity = verify_device_identity(&drive)?;
            let vol_path = to_wide(&format!(r"\\.\{drive}"));
            let handle = unsafe {
                CreateFileW(
                    vol_path.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    0,
                )
            };
            if handle == INVALID_HANDLE_VALUE || handle == 0 {
                let err = unsafe { GetLastError() };
                return Err(ProtocolError::Transport(format!(
                    "Cannot open the checked DS100 volume (Win32 {err}). Close other clients and reconnect the device."
                )));
            }

            let mut dev_num = StorageDeviceNumber {
                device_type: 0,
                device_number: 0,
                partition_number: 0,
            };
            let mut returned = 0u32;
            let ok = unsafe {
                DeviceIoControl(
                    handle,
                    IOCTL_STORAGE_GET_DEVICE_NUMBER,
                    std::ptr::null_mut(),
                    0,
                    (&mut dev_num as *mut StorageDeviceNumber).cast(),
                    std::mem::size_of::<StorageDeviceNumber>() as u32,
                    &mut returned,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                unsafe {
                    CloseHandle(handle);
                }
                return Err(ProtocolError::Transport(format!(
                    "Cannot confirm the opened DS100 disk number (Win32 {err})."
                )));
            }
            if returned as usize != std::mem::size_of::<StorageDeviceNumber>()
                || dev_num.device_type != 7
                || dev_num.device_number != identity.index
            {
                unsafe {
                    CloseHandle(handle);
                }
                return Err(ProtocolError::Transport(
                    "The opened volume does not match the checked physical disk.".into(),
                ));
            }

            Ok(Self {
                identity,
                handle: Some(handle),
                timeout_seconds,
            })
        }
    }

    impl Drop for ScsiTransport {
        fn drop(&mut self) {
            self.close();
        }
    }

    impl Transport for ScsiTransport {
        fn exchange(&mut self, cdb: &[u8; 16]) -> Result<Vec<u8>, ProtocolError> {
            let Some(handle) = self.handle else {
                return Err(ProtocolError::Transport("The DS100 transport is closed.".into()));
            };
            let transfer_len = validate_and_calc_transfer_len(cdb)?;
            let mut data = vec![0u8; MAX_PAYLOAD + HEADER_SIZE];

            let mut packet = ScsiPacket {
                request: ScsiPassThroughDirect {
                    length: std::mem::size_of::<ScsiPassThroughDirect>() as u16,
                    scsi_status: 0,
                    path_id: 0,
                    target_id: 0,
                    lun: 0,
                    cdb_length: 16,
                    sense_info_length: 32,
                    data_in: 1,
                    data_transfer_length: transfer_len as u32,
                    time_out_value: self.timeout_seconds,
                    data_buffer: data.as_mut_ptr().cast(),
                    sense_info_offset: std::mem::offset_of!(ScsiPacket, sense) as u32,
                    cdb: *cdb,
                },
                padding: 0,
                sense: [0u8; 32],
            };

            let mut returned = 0u32;
            let pkt_size = std::mem::size_of::<ScsiPacket>() as u32;
            let ok = unsafe {
                DeviceIoControl(
                    handle,
                    IOCTL_SCSI_PASS_THROUGH_DIRECT,
                    (&mut packet as *mut ScsiPacket).cast(),
                    pkt_size,
                    (&mut packet as *mut ScsiPacket).cast(),
                    pkt_size,
                    &mut returned,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                // Immediately release the Windows volume handle on device/I/O failure so PnP
                // can tear down the unplugged stack cleanly and allow rapid USB re-plugging.
                self.close();
                return Err(ProtocolError::Transport(format!(
                    "The SCSI request failed (Win32 {err})."
                )));
            }
            if packet.request.scsi_status != 0 {
                return Err(ProtocolError::Transport(
                    "The device rejected the remote command. Stock firmware has no remote service (requires rle7/R11 patch)."
                        .into(),
                ));
            }
            let got = packet.request.data_transfer_length as usize;
            if got > data.len() {
                return Err(ProtocolError::Transport(
                    "The driver reported an invalid transfer length.".into(),
                ));
            }
            data.truncate(got);
            Ok(data)
        }

        fn close(&mut self) {
            if let Some(h) = self.handle.take() {
                unsafe {
                    CloseHandle(h);
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod platform_impl {
    use super::*;
    use std::ffi::{c_int, c_ulong, c_void};
    use std::fs::{File, OpenOptions};
    use std::io::ErrorKind;
    use std::os::fd::AsRawFd;
    use std::path::Path;

    const SG_IO: c_ulong = 0x2285;
    const SG_DXFER_FROM_DEV: c_int = -3;
    const DS100_SECTORS_16MIB: u64 = 16_777_216 / 512;
    const DS100_SERIAL: &str = "ATK-DSO-V1.0.0";

    #[repr(C)]
    pub(super) struct SgIoHdr {
        interface_id: c_int,
        dxfer_direction: c_int,
        cmd_len: u8,
        mx_sb_len: u8,
        iovec_count: u16,
        dxfer_len: u32,
        dxferp: *mut c_void,
        cmdp: *mut u8,
        sbp: *mut u8,
        timeout: u32,
        flags: u32,
        pack_id: c_int,
        usr_ptr: *mut c_void,
        status: u8,
        masked_status: u8,
        msg_status: u8,
        sb_len_wr: u8,
        host_status: u16,
        driver_status: u16,
        resid: c_int,
        duration: u32,
        info: u32,
    }

    extern "C" {
        fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    }

    fn read_trimmed(path: &Path) -> Option<String> {
        std::fs::read_to_string(path)
            .ok()
            .map(|s| s.trim().to_string())
    }

    fn unescape_mount_field(s: &str) -> String {
        s.replace(r"\040", " ")
            .replace(r"\011", "\t")
            .replace(r"\012", "\n")
            .replace(r"\134", "\\")
    }

    fn read_proc_mounts() -> Vec<(String, String)> {
        let Ok(txt) = std::fs::read_to_string("/proc/mounts") else {
            return Vec::new();
        };
        txt.lines()
            .filter_map(|line| {
                let mut parts = line.split_whitespace();
                let dev = parts.next()?;
                let mnt = parts.next()?;
                Some((dev.to_string(), unescape_mount_field(mnt)))
            })
            .collect()
    }

    fn strip_partition_suffix(name: &str) -> String {
        if let Some(rest) = name.strip_prefix("sd") {
            let base: String = rest.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
            if !base.is_empty() {
                return format!("sd{base}");
            }
        }
        name.to_string()
    }

    fn verify_sysfs_block(blk: &str, drive_label: String) -> Result<DeviceIdentity, ProtocolError> {
        let sys_blk = Path::new("/sys/block").join(blk);
        if !sys_blk.exists() {
            return Err(ProtocolError::Transport(format!(
                "Block device '/dev/{blk}' is not present in /sys/block."
            )));
        }
        let sectors: u64 = read_trimmed(&sys_blk.join("size"))
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        if sectors != DS100_SECTORS_16MIB {
            return Err(ProtocolError::Transport(
                "The physical disk size does not match the supported 16 MiB DS100.".into(),
            ));
        }

        let dev_dir = sys_blk.join("device");
        let vendor = read_trimmed(&dev_dir.join("vendor")).unwrap_or_default();
        let model_raw = read_trimmed(&dev_dir.join("model")).unwrap_or_default();
        if vendor != "ATK" || !model_raw.starts_with("DSO100") {
            return Err(ProtocolError::Transport(
                "The disk vendor/model does not match the supported ATK DSO100.".into(),
            ));
        }

        let mut cur = std::fs::canonicalize(&dev_dir).ok();
        let mut matched_usb = None;
        for _ in 0..6 {
            let Some(dir) = cur.clone() else {
                break;
            };
            if let (Some(vid), Some(pid)) = (
                read_trimmed(&dir.join("idVendor")),
                read_trimmed(&dir.join("idProduct")),
            ) {
                let serial = read_trimmed(&dir.join("serial")).unwrap_or_default();
                if vid.eq_ignore_ascii_case("28e9")
                    && pid.eq_ignore_ascii_case("028f")
                    && serial == DS100_SERIAL
                {
                    matched_usb = Some(format!(
                        "USB\\VID_{}&PID_{}\\{serial}",
                        vid.to_ascii_uppercase(),
                        pid.to_ascii_uppercase()
                    ));
                    break;
                }
            }
            cur = dir.parent().map(Path::to_path_buf);
        }

        let Some(usb_device_id) = matched_usb else {
            return Err(ProtocolError::Transport(
                "The device's USB parent does not match VID 28E9, PID 028F, serial ATK-DSO-V1.0.0."
                    .into(),
            ));
        };

        Ok(DeviceIdentity {
            drive: drive_label,
            index: 0,
            device_id: format!("/dev/{blk}"),
            model: "ATK DSO100 USB Device".to_string(),
            pnp_device_id: format!("USBSTOR\\DISK&VEN_{vendor}&PROD_{model_raw}\\{DS100_SERIAL}"),
            usb_device_id,
        })
    }

    pub fn find_atk_drives() -> Vec<String> {
        let Ok(entries) = std::fs::read_dir("/sys/block") else {
            return Vec::new();
        };
        let mounts = read_proc_mounts();
        let mut found = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("sd") {
                continue;
            }
            if verify_sysfs_block(&name, format!("/dev/{name}")).is_ok() {
                let dev_prefix = format!("/dev/{name}");
                let mount_point = mounts
                    .iter()
                    .find(|(dev, _)| dev == &dev_prefix || dev.starts_with(&dev_prefix))
                    .map(|(_, mnt)| mnt.clone());
                found.push(mount_point.unwrap_or(dev_prefix));
            }
        }
        found.sort();
        found
    }

    pub fn verify_device_identity(root: &str) -> Result<DeviceIdentity, ProtocolError> {
        let trimmed = root.trim();
        let norm_mnt = trimmed.trim_end_matches('/');
        let dev_path = if trimmed.starts_with("/dev/") {
            trimmed.to_string()
        } else {
            let mounts = read_proc_mounts();
            mounts
                .into_iter()
                .find(|(_, mnt)| mnt.trim_end_matches('/') == norm_mnt)
                .map(|(dev, _)| dev)
                .ok_or_else(|| {
                    ProtocolError::Transport(format!(
                        "Mount point '{trimmed}' does not map to a mounted /dev block device."
                    ))
                })?
        };

        let leaf = Path::new(&dev_path)
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| ProtocolError::Transport("Invalid Linux device path.".into()))?;

        let blk = if leaf.starts_with("sg") {
            let blk_dir = Path::new("/sys/class/scsi_generic")
                .join(leaf)
                .join("device/block");
            std::fs::read_dir(&blk_dir)
                .ok()
                .and_then(|mut it| it.next())
                .and_then(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .ok_or_else(|| {
                    ProtocolError::Transport(format!("Cannot map '{dev_path}' to a block device."))
                })?
        } else {
            strip_partition_suffix(leaf)
        };

        verify_sysfs_block(&blk, trimmed.to_string())
    }

    pub struct ScsiTransport {
        pub identity: DeviceIdentity,
        file: Option<File>,
        timeout_seconds: u32,
    }

    impl ScsiTransport {
        pub fn open(root: &str, timeout_seconds: u32) -> Result<Self, ProtocolError> {
            if !(1..=30).contains(&timeout_seconds) {
                return Err(ProtocolError::Transport(
                    "The SCSI timeout must be from 1 to 30 seconds.".into(),
                ));
            }
            let identity = verify_device_identity(root)?;
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&identity.device_id)
                .map_err(|e| {
                    if e.kind() == ErrorKind::PermissionDenied {
                        ProtocolError::Transport(format!(
                            "Permission denied opening {} for SG_IO. Install packaging/linux/99-alientek-ds100.rules into /etc/udev/rules.d/ and reload udev.",
                            identity.device_id
                        ))
                    } else {
                        ProtocolError::Transport(format!(
                            "Cannot open DS100 device {}: {e}",
                            identity.device_id
                        ))
                    }
                })?;

            Ok(Self {
                identity,
                file: Some(file),
                timeout_seconds,
            })
        }
    }

    impl Drop for ScsiTransport {
        fn drop(&mut self) {
            self.close();
        }
    }

    impl Transport for ScsiTransport {
        fn exchange(&mut self, cdb: &[u8; 16]) -> Result<Vec<u8>, ProtocolError> {
            let Some(file) = self.file.as_ref() else {
                return Err(ProtocolError::Transport("The DS100 transport is closed.".into()));
            };
            let transfer_len = validate_and_calc_transfer_len(cdb)?;
            let mut data = vec![0u8; MAX_PAYLOAD + HEADER_SIZE];
            let mut sense = [0u8; 32];
            let mut cdb_buf = *cdb;

            let mut hdr = SgIoHdr {
                interface_id: b'S' as c_int,
                dxfer_direction: SG_DXFER_FROM_DEV,
                cmd_len: 16,
                mx_sb_len: sense.len() as u8,
                iovec_count: 0,
                dxfer_len: transfer_len as u32,
                dxferp: data.as_mut_ptr().cast(),
                cmdp: cdb_buf.as_mut_ptr(),
                sbp: sense.as_mut_ptr(),
                timeout: self.timeout_seconds.saturating_mul(1000),
                flags: 0,
                pack_id: 0,
                usr_ptr: std::ptr::null_mut(),
                status: 0,
                masked_status: 0,
                msg_status: 0,
                sb_len_wr: 0,
                host_status: 0,
                driver_status: 0,
                resid: 0,
                duration: 0,
                info: 0,
            };

            let rc = unsafe { ioctl(file.as_raw_fd(), SG_IO, &mut hdr as *mut SgIoHdr) };
            if rc < 0 {
                let err = std::io::Error::last_os_error();
                return Err(ProtocolError::Transport(format!(
                    "Linux SG_IO ioctl failed on {}: {err}",
                    self.identity.device_id
                )));
            }
            if hdr.status != 0 || hdr.host_status != 0 || hdr.driver_status != 0 {
                return Err(ProtocolError::Transport(
                    "The device rejected the remote command. Stock firmware has no remote service (requires rle7/R11 patch)."
                        .into(),
                ));
            }
            let resid = hdr.resid.max(0) as usize;
            let got = transfer_len.saturating_sub(resid);
            if got > data.len() {
                return Err(ProtocolError::Transport(
                    "The SG driver reported an invalid transfer length.".into(),
                ));
            }
            data.truncate(got);
            Ok(data)
        }

        fn close(&mut self) {
            self.file = None;
        }
    }
}

#[cfg(target_os = "macos")]
mod platform_impl {
    use super::*;

    pub fn find_atk_drives() -> Vec<String> {
        let Ok(entries) = std::fs::read_dir("/Volumes") else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "ATK-DSO" || name.starts_with("ATK-DSO ") {
                out.push(entry.path().to_string_lossy().into_owned());
            }
        }
        out.sort();
        out
    }

    pub fn verify_device_identity(_root: &str) -> Result<DeviceIdentity, ProtocolError> {
        Err(ProtocolError::Transport(
            "Live USB SCSI pass-through is unavailable on macOS because Apple's IOUSBMassStorageDriver reserves BOT/SCSI access. Use --demo Simulator, Firmware Wizard, and /Volumes/ATK-DSO CSV/BMP analysis natively on macOS.".into(),
        ))
    }

    pub struct ScsiTransport;

    impl ScsiTransport {
        pub fn open(_root: &str, _timeout_seconds: u32) -> Result<Self, ProtocolError> {
            Err(ProtocolError::Transport(
                "Live USB SCSI pass-through is unavailable on macOS (Apple IOUSBMassStorageDriver restricts vendor SCSI CDB pass-through). Simulator (--demo), Firmware Wizard, and /Volumes/ATK-DSO CSV/BMP analysis are fully supported.".into(),
            ))
        }
    }

    impl Transport for ScsiTransport {
        fn exchange(&mut self, _cdb: &[u8; 16]) -> Result<Vec<u8>, ProtocolError> {
            Err(ProtocolError::Transport(
                "Live USB SCSI pass-through is unavailable on macOS.".into(),
            ))
        }

        fn close(&mut self) {}
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod platform_impl {
    use super::*;

    pub fn find_atk_drives() -> Vec<String> {
        Vec::new()
    }

    pub fn verify_device_identity(_root: &str) -> Result<DeviceIdentity, ProtocolError> {
        Err(ProtocolError::Transport(
            "The SCSI transport is supported on Windows and Linux only.".into(),
        ))
    }

    pub struct ScsiTransport;

    impl ScsiTransport {
        pub fn open(_root: &str, _timeout_seconds: u32) -> Result<Self, ProtocolError> {
            Err(ProtocolError::Transport(
                "The SCSI transport is supported on Windows and Linux only.".into(),
            ))
        }
    }

    impl Transport for ScsiTransport {
        fn exchange(&mut self, _cdb: &[u8; 16]) -> Result<Vec<u8>, ProtocolError> {
            Err(ProtocolError::Transport(
                "The SCSI transport is supported on Windows and Linux only.".into(),
            ))
        }

        fn close(&mut self) {}
    }
}

pub use platform_impl::{find_atk_drives, verify_device_identity, ScsiTransport};

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(windows, target_pointer_width = "64"))]
    #[test]
    fn scsi_pass_through_direct_layout_64bit() {
        assert_eq!(std::mem::size_of::<ScsiPassThroughDirect>(), 56);
        assert_eq!(std::mem::offset_of!(ScsiPacket, sense), 60);
        assert_eq!(std::mem::size_of::<SpDevinfoData>(), 32);
        assert_eq!(std::mem::size_of::<SpDeviceInterfaceData>(), 32);
        assert_eq!(std::mem::size_of::<DiskGeometry>(), 24);
        assert_eq!(std::mem::offset_of!(DiskGeometryEx, disk_size), 24);
        assert_eq!(std::mem::offset_of!(VolumeDiskExtents, extents), 8);
    }

    #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
    #[test]
    fn linux_sg_io_hdr_layout_64bit() {
        assert_eq!(std::mem::size_of::<platform_impl::SgIoHdr>(), 88);
    }

    #[test]
    fn drive_normalization() {
        assert_eq!(normalize_drive_name("e:/").unwrap(), "E:");
        assert_eq!(normalize_drive_name("F:\\").unwrap(), "F:");
        assert!(normalize_drive_name("C:\\Users").is_err());
    }

    #[test]
    #[ignore]
    fn live_ds100_identity_benchmark() {
        let t0 = std::time::Instant::now();
        let drives = find_atk_drives();
        let find_ms = t0.elapsed().as_secs_f64() * 1000.0;
        println!("find_atk_drives => {drives:?} ({find_ms:.2} ms)");
        assert!(!drives.is_empty(), "No ATK-DSO removable drive detected");

        let t1 = std::time::Instant::now();
        let id = verify_device_identity(&drives[0]).expect("verify_device_identity failed");
        let verify_ms = t1.elapsed().as_secs_f64() * 1000.0;
        println!("verify_device_identity => {id:?} ({verify_ms:.2} ms)");
        assert_eq!(id.model, "ATK DSO100 USB Device");
        assert!(id.usb_device_id.to_ascii_uppercase().contains("VID_28E9&PID_028F"));
    }
}
