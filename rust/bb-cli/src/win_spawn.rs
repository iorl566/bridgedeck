//! 无继承句柄的 detached spawn（Windows）。
//!
//! 背景：只把 stdio 重定向到 NUL 并不能阻止
//! 调用方（例如 `bb-cli` 的父进程）的管道句柄被子进程继承。被 daemon 继承后，
//! 父进程要等管道 EOF，会表现为 `bb-cli status | cat` 或测试 `wait_with_output()` 卡住。
//!
//! 做法：`CreateProcessW` + `EXTENDED_STARTUPINFO_PRESENT` +
//! `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`，只允许 NUL 句柄被继承；daemon 拿不到 CLI 的
//! stdout/stderr 管道。

/// 启动调用方已构造好的 detached 命令。
///
/// 程序路径由调用方在 `Command::new` 处决定（自身 / 同目录助手 / 安装目录入口），这样
/// `app lift` 能在调用点看出启动的是自身或产品入口，而不是原程序；本模块只处理平台差异。
pub fn spawn_detached(command: &mut std::process::Command) -> Result<u32, String> {
    #[cfg(windows)]
    {
        imp::spawn(command)
    }
    #[cfg(not(windows))]
    {
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let program = command.get_program().to_string_lossy().into_owned();
        command
            .spawn()
            .map(|child| child.id())
            .map_err(|error| format!("启动 {program} 失败：{error}"))
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::{OsStr, OsString};
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr;

    use windows_sys::Win32::Foundation::{
        CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList,
        UpdateProcThreadAttribute, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT,
        EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
        STARTF_USESTDHANDLES, STARTUPINFOEXW,
    };

    fn quote(arg: &OsStr) -> String {
        let text = arg.to_string_lossy();
        if text.is_empty() {
            return "\"\"".to_string();
        }
        if !text.contains([' ', '\t', '"']) {
            return text.into_owned();
        }
        let mut out = String::from("\"");
        let mut backslashes = 0usize;
        for character in text.chars() {
            match character {
                '\\' => {
                    backslashes += 1;
                    out.push('\\');
                }
                '"' => {
                    out.push_str(&"\\".repeat(backslashes * 2 + 1));
                    out.push('"');
                    backslashes = 0;
                }
                other => {
                    backslashes = 0;
                    out.push(other);
                }
            }
        }
        out.push_str(&"\\".repeat(backslashes * 2));
        out.push('"');
        out
    }

    fn environment_block(extra: &[(String, OsString)]) -> Vec<u16> {
        let mut entries: Vec<(OsString, OsString)> = std::env::vars_os().collect();
        for (key, value) in extra {
            entries.retain(|(existing, _)| !existing.to_string_lossy().eq_ignore_ascii_case(key));
            entries.push((OsString::from(key), value.clone()));
        }
        let mut block = Vec::new();
        for (key, value) in entries {
            block.extend(key.encode_wide());
            block.push('=' as u16);
            block.extend(value.encode_wide());
            block.push(0);
        }
        block.push(0);
        block
    }

    fn open_nul(inheritable: bool) -> Result<HANDLE, String> {
        let name: Vec<u16> = "NUL\0".encode_utf16().collect();
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: ptr::null_mut(),
            bInheritHandle: if inheritable { 1 } else { 0 },
        };
        // SAFETY: `name` is a NUL-terminated UTF-16 buffer; CreateFileW only reads it.
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                &attributes,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                0,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(format!(
                "打开 NUL 失败：{}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(handle)
    }

    pub(super) fn spawn(command: &mut std::process::Command) -> Result<u32, String> {
        let exe = PathBuf::from(command.get_program());
        let args: Vec<OsString> = command.get_args().map(|arg| arg.to_os_string()).collect();
        let env: Vec<(String, OsString)> = command
            .get_envs()
            .filter_map(|(key, value)| {
                Some((key.to_string_lossy().into_owned(), value?.to_os_string()))
            })
            .collect();
        spawn_exe(&exe, &args, &env)
    }

    fn spawn_exe(exe: &Path, args: &[OsString], env: &[(String, OsString)]) -> Result<u32, String> {
        let mut command_line = quote(exe.as_os_str());
        for argument in args {
            command_line.push(' ');
            command_line.push_str(&quote(argument.as_os_str()));
        }
        let mut command_line: Vec<u16> = command_line
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let environment = environment_block(env);

        let nul = open_nul(true)?;
        let guard = HandleGuard(nul);

        // 属性列表：只允许 NUL 句柄被继承。
        let mut size = 0usize;
        // SAFETY: a null list pointer asks Win32 only for the required buffer size.
        unsafe {
            InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut size);
        }
        if size == 0 {
            return Err("初始化句柄继承列表失败".to_string());
        }
        let mut buffer = vec![0u8; size];
        let list = buffer.as_mut_ptr() as *mut _;
        // SAFETY: `buffer` holds at least `size` bytes reported by the sizing call; `list` points into it.
        if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) } == 0 {
            return Err(format!(
                "初始化句柄继承列表失败：{}",
                std::io::Error::last_os_error()
            ));
        }
        let attribute_guard = AttributeGuard(list);
        let mut handles: [HANDLE; 1] = [nul];
        // SAFETY: `list` was initialized above; `handles` lives on this stack frame and is copied by the call.
        if unsafe {
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_mut_ptr() as *const _,
                std::mem::size_of::<HANDLE>(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(format!(
                "设置句柄继承列表失败：{}",
                std::io::Error::last_os_error()
            ));
        }

        // SAFETY: STARTUPINFOEXW is a plain-old-data Win32 struct; zeroed is a valid initial state.
        let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = nul;
        startup.StartupInfo.hStdOutput = nul;
        startup.StartupInfo.hStdError = nul;
        startup.lpAttributeList = list;

        // SAFETY: PROCESS_INFORMATION is plain-old-data; zeroed is valid before CreateProcessW fills it.
        let mut process_info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: command/application pointers are valid NUL-terminated UTF-16; startup/process_info are initialized.
        let created = unsafe {
            CreateProcessW(
                ptr::null(),
                command_line.as_mut_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                1,
                CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                environment.as_ptr() as *const _,
                ptr::null(),
                &startup.StartupInfo,
                &mut process_info,
            )
        };
        if created == 0 {
            return Err(format!(
                "CreateProcessW 失败：{}",
                std::io::Error::last_os_error()
            ));
        }
        let pid = process_info.dwProcessId;
        // SAFETY: both handles came from the successful CreateProcessW above and are closed exactly once.
        unsafe {
            CloseHandle(process_info.hThread);
            CloseHandle(process_info.hProcess);
        }
        drop(attribute_guard);
        drop(guard);
        Ok(pid)
    }

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            // SAFETY: the guard owns this valid open handle; CloseHandle tolerates a null handle.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    struct AttributeGuard(*mut std::ffi::c_void);
    impl Drop for AttributeGuard {
        fn drop(&mut self) {
            // SAFETY: the list was initialized by InitializeProcThreadAttributeList and is deleted once.
            unsafe {
                DeleteProcThreadAttributeList(self.0 as *mut _);
            }
        }
    }
}
