//! 文件被占用时的自动解除：更新/备份遇到 Windows「拒绝访问 / 共享冲突」时，
//! 通过 Restart Manager 找出占用相关路径的进程并强制结束，然后立即重试。
//!
//! 不等待用户手动关闭占用程序：占用进程结束后句柄随之释放，写入流水线直接继续。
//! 本程序自身与系统关键进程不会被结束；确实解除不了时返回明确错误。

use std::cell::RefCell;
use std::path::Path;
use std::time::Duration;

/// 最多尝试几轮「解除占用 → 重试」：有时同一路径被多个进程分别持有。
const MAX_ATTEMPTS: usize = 3;
/// 强制结束进程后给它一点时间真正释放句柄。
const RELEASE_SETTLE: Duration = Duration::from_millis(150);

thread_local! {
    /// 本次线程上自动结束的进程名，供上层在结果提示里说明发生了什么。
    static RELEASED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// 取走自上次调用以来自动结束的占用进程名。
pub(crate) fn take_released_apps() -> Vec<String> {
    RELEASED.with(|released| std::mem::take(&mut *released.borrow_mut()))
}

fn record_released(apps: Vec<String>) {
    RELEASED.with(|released| released.borrow_mut().extend(apps));
}

/// 判断错误是否属于「文件被其他进程占用」。
pub(crate) fn is_file_busy(error: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        // 拒绝访问(5)、共享冲突(32)、锁冲突(33)。
        matches!(error.raw_os_error(), Some(5) | Some(32) | Some(33))
    }
    #[cfg(not(windows))]
    {
        let _ = error;
        false
    }
}

/// 遇到文件被占用就自动解除占用后重试；不等待用户操作。
pub(crate) fn retry_file_busy<T>(
    paths: &[&Path],
    mut operation: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    let mut released_any = false;
    for attempt in 0..MAX_ATTEMPTS {
        match operation() {
            Err(error) if is_file_busy(&error) => {
                if attempt + 1 == MAX_ATTEMPTS {
                    return Err(occupied_error(&error, released_any));
                }
                match release_holders(paths) {
                    Ok(apps) if !apps.is_empty() => {
                        record_released(apps);
                        released_any = true;
                        std::thread::sleep(RELEASE_SETTLE);
                    }
                    _ => return Err(occupied_error(&error, released_any)),
                }
            }
            result => return result,
        }
    }
    unreachable!("循环在最后一次尝试必然返回")
}

fn occupied_error(error: &std::io::Error, released: bool) -> std::io::Error {
    let message = if released {
        format!("文件被占用，自动解除占用后仍无法访问：{error}")
    } else {
        format!("文件被其他进程占用且无法自动解除，请关闭占用程序后重试：{error}")
    };
    std::io::Error::new(error.kind(), message)
}

#[cfg(windows)]
fn release_holders(paths: &[&Path]) -> Result<Vec<String>, String> {
    win::terminate_holders(paths)
}

#[cfg(not(windows))]
fn release_holders(_paths: &[&Path]) -> Result<Vec<String>, String> {
    Ok(Vec::new())
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    type Dword = u32;
    type Uint = u32;
    type Bool = i32;
    type Wchar = u16;

    const ERROR_SUCCESS: Dword = 0;
    const ERROR_MORE_DATA: Dword = 234;
    /// Restart Manager 标记的系统关键进程，绝不结束。
    const RM_CRITICAL_APP: Dword = 1000;
    const PROCESS_TERMINATE: Dword = 0x0001;
    /// 注册文件数量上限：避免异常的大目录把一次失败拖成遍历整块盘。
    const MAX_RESOURCES: usize = 4096;

    #[repr(C)]
    struct FileTime {
        low: Dword,
        high: Dword,
    }

    #[repr(C)]
    struct RmUniqueProcess {
        process_id: Dword,
        process_start_time: FileTime,
    }

    #[repr(C)]
    struct RmProcessInfo {
        process: RmUniqueProcess,
        app_name: [Wchar; 256],
        service_short_name: [Wchar; 64],
        application_type: Dword,
        app_status: Dword,
        ts_session_id: Dword,
        restartable: Bool,
    }

    #[link(name = "rstrtmgr")]
    extern "system" {
        fn RmStartSession(session: *mut Dword, flags: Dword, key: *mut Wchar) -> Dword;
        fn RmRegisterResources(
            session: Dword,
            n_files: Uint,
            files: *const *const Wchar,
            n_apps: Uint,
            apps: *const c_void,
            n_services: Uint,
            services: *const *const Wchar,
        ) -> Dword;
        fn RmGetList(
            session: Dword,
            needed: *mut Uint,
            count: *mut Uint,
            infos: *mut RmProcessInfo,
            reasons: *mut Dword,
        ) -> Dword;
        fn RmEndSession(session: Dword) -> Dword;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: Dword, inherit: Bool, pid: Dword) -> *mut c_void;
        fn TerminateProcess(process: *mut c_void, exit_code: Uint) -> Bool;
        fn CloseHandle(handle: *mut c_void) -> Bool;
    }

    fn wide(path: &Path) -> Vec<Wchar> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    /// 占用可能落在目录下任意一个文件（或目录本身）上，全部登记给 Restart Manager。
    fn collect_resources(path: &Path, out: &mut Vec<Vec<Wchar>>) {
        if out.len() >= MAX_RESOURCES {
            return;
        }
        let absolute = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        out.push(wide(&absolute));
        let is_dir = std::fs::symlink_metadata(&absolute)
            .map(|meta| meta.is_dir())
            .unwrap_or(false);
        if !is_dir {
            return;
        }
        let Ok(entries) = std::fs::read_dir(&absolute) else {
            return;
        };
        for entry in entries.flatten() {
            if out.len() >= MAX_RESOURCES {
                break;
            }
            let child = entry.path();
            let is_real_dir = entry
                .file_type()
                .map(|kind| kind.is_dir())
                .unwrap_or(false);
            if is_real_dir {
                collect_resources(&child, out);
            } else {
                out.push(wide(&child));
            }
        }
    }

    fn zeroed_info() -> RmProcessInfo {
        RmProcessInfo {
            process: RmUniqueProcess {
                process_id: 0,
                process_start_time: FileTime { low: 0, high: 0 },
            },
            app_name: [0; 256],
            service_short_name: [0; 64],
            application_type: 0,
            app_status: 0,
            ts_session_id: 0,
            restartable: 0,
        }
    }

    fn app_name(info: &RmProcessInfo) -> Option<String> {
        let end = info
            .app_name
            .iter()
            .position(|ch| *ch == 0)
            .unwrap_or(info.app_name.len());
        let name = String::from_utf16_lossy(&info.app_name[..end])
            .trim()
            .to_string();
        (!name.is_empty()).then_some(name)
    }

    pub(super) fn terminate_holders(paths: &[&Path]) -> Result<Vec<String>, String> {
        let mut resources = Vec::new();
        for path in paths {
            collect_resources(path, &mut resources);
        }
        if resources.is_empty() {
            return Ok(Vec::new());
        }
        let file_ptrs: Vec<*const Wchar> = resources.iter().map(|file| file.as_ptr()).collect();

        unsafe {
            let mut session = 0u32;
            let mut key = [0u16; 33];
            let status = RmStartSession(&mut session, 0, key.as_mut_ptr());
            if status != ERROR_SUCCESS {
                return Err(format!("Restart Manager 启动失败（{status}）"));
            }
            let status = RmRegisterResources(
                session,
                file_ptrs.len() as Uint,
                file_ptrs.as_ptr(),
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
            );
            if status != ERROR_SUCCESS {
                RmEndSession(session);
                return Err(format!("Restart Manager 登记文件失败（{status}）"));
            }

            let mut needed = 0u32;
            let mut count = 0u32;
            let mut reasons = 0u32;
            let status = RmGetList(
                session,
                &mut needed,
                &mut count,
                std::ptr::null_mut(),
                &mut reasons,
            );
            if status != ERROR_SUCCESS && status != ERROR_MORE_DATA {
                RmEndSession(session);
                return Err(format!("Restart Manager 查询占用进程失败（{status}）"));
            }

            let mut infos = Vec::new();
            if needed > 0 {
                infos.resize_with(needed as usize, zeroed_info);
                count = needed;
                let status = RmGetList(
                    session,
                    &mut needed,
                    &mut count,
                    infos.as_mut_ptr(),
                    &mut reasons,
                );
                if status != ERROR_SUCCESS {
                    RmEndSession(session);
                    return Err(format!("Restart Manager 读取占用进程失败（{status}）"));
                }
                infos.truncate(count as usize);
            }

            let own_pid = std::process::id();
            let mut terminated = Vec::new();
            for info in &infos {
                let pid = info.process.process_id;
                // 跳过系统空闲进程、System 进程、关键进程与自身。
                if pid == 0 || pid == 4 || pid == own_pid || info.application_type == RM_CRITICAL_APP {
                    continue;
                }
                let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
                if handle.is_null() {
                    continue;
                }
                let killed = TerminateProcess(handle, 1);
                CloseHandle(handle);
                if killed != 0 {
                    terminated.push(
                        app_name(info).unwrap_or_else(|| format!("进程 {pid}")),
                    );
                }
            }
            RmEndSession(session);
            Ok(terminated)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn take_released_apps_clears_the_pending_list() {
        record_released(vec!["demo.exe".into()]);
        assert_eq!(take_released_apps(), vec!["demo.exe".to_string()]);
        assert!(take_released_apps().is_empty());
    }

    #[test]
    fn unlocked_operation_runs_once_without_touching_processes() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("out.txt");
        let result = retry_file_busy(&[dir.path()], || Ok(42)).unwrap();
        assert_eq!(result, 42);
        assert!(!target.exists());
        assert!(take_released_apps().is_empty());
    }

    /// 占用者是本进程自己时不能自杀，只能给出明确的手动处理提示。
    #[cfg(windows)]
    #[test]
    fn own_process_lock_is_reported_instead_of_terminating_self() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = tempdir().unwrap();
        let source = dir.path().join("a.txt");
        let target = dir.path().join("b.txt");
        std::fs::write(&source, "data").unwrap();
        let _locked = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&source)
            .unwrap();

        let error = retry_file_busy(&[&source], || std::fs::copy(&source, &target)).unwrap_err();
        assert!(
            error.to_string().contains("无法自动解除"),
            "自身占用要明确报错：{error}"
        );
        assert!(std::fs::metadata(&source).is_ok(), "不能影响本进程");
    }

    /// 其他进程独占文件时直接结束它，不等用户手动关闭。
    #[cfg(windows)]
    #[test]
    fn foreign_process_lock_is_terminated_and_operation_continues() {
        use std::process::{Command, Stdio};
        use std::time::Instant;

        let dir = tempdir().unwrap();
        let source = dir.path().join("a.txt");
        let target = dir.path().join("b.txt");
        let ready = dir.path().join("ready.txt");
        std::fs::write(&source, "data").unwrap();

        let script = format!(
            "$f=[System.IO.File]::Open('{}','Open','ReadWrite','None'); Set-Content -Path '{}' -Value '1'; Start-Sleep -Seconds 30",
            source.display().to_string().replace('\'', "''"),
            ready.display().to_string().replace('\'', "''"),
        );
        let mut child = Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", &script])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let started = Instant::now();
        while !ready.exists() && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(ready.exists(), "子进程应当已独占文件");

        let result = retry_file_busy(&[&source], || std::fs::copy(&source, &target));
        let _ = child.kill();
        let _ = child.wait();
        result.expect("结束占用进程后复制应当成功");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "data");
        assert!(
            !take_released_apps().is_empty(),
            "应当记录被自动结束的进程"
        );
    }
}
