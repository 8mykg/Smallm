use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
#[cfg(unix)]
use std::time::{Duration, Instant};

const MAX_STDERR_LINES: usize = 30;

/// 127.0.0.1 の空きポートを OS に自動割り当てさせて取得する（絶対条件 3）
pub fn allocate_loopback_port() -> Result<u16, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|e| format!("ローカル空きポートの確保に失敗しました: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("割り当てポートの取得に失敗しました: {e}"))?
        .port();
    drop(listener);
    Ok(port)
}

/// OS ごとの標準実行ファイル名
pub fn default_server_binary_name() -> &'static str {
    if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    }
}

/// ローカル環境から llama-server バイナリを解決する（外部通信・自動DLは一切行わない）
pub fn resolve_server_binary(explicit: Option<&str>, bin_dir: &Path) -> Result<PathBuf, String> {
    if let Some(custom) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let path = PathBuf::from(custom);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!(
            "指定された llama-server が見つかりません: {}",
            path.display()
        ));
    }

    let bin_name = default_server_binary_name();

    // 1. OS標準ユーザーデータ領域の bin/ 配下
    let in_data_bin = bin_dir.join(bin_name);
    if in_data_bin.is_file() {
        return Ok(in_data_bin);
    }

    // 2. PATH 環境変数内を探索
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    // 3. macOS / Unix の一般的なローカル導入先（Homebrew 等）
    #[cfg(unix)]
    {
        for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
            let candidate = Path::new(dir).join(bin_name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    Err(format!(
        "{bin_name} が見つかりませんでした。設定パネルからパスを指定するか、PATH または {} に配置してください（README.md 参照）。",
        bin_dir.display()
    ))
}

/// Windows 向け Job Object ガード（親プロセス強制終了時にも子プロセスを OS 側で確実終了させる）
#[cfg(windows)]
struct WindowsJobGuard {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for WindowsJobGuard {}

#[cfg(windows)]
impl WindowsJobGuard {
    fn attach_to_child(child: &Child) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }

            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

            let ok_set = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok_set == 0 {
                CloseHandle(job);
                return None;
            }

            let proc_handle = child.as_raw_handle() as HANDLE;
            let ok_assign = AssignProcessToJobObject(job, proc_handle);
            if ok_assign == 0 {
                CloseHandle(job);
                return None;
            }

            Some(Self { handle: job })
        }
    }
}

#[cfg(windows)]
impl Drop for WindowsJobGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

/// llama-server 子プロセスの安全なライフサイクル管理
/// Drop 実装によりアプリ終了時・エラー時・パニック時の確実な終了を保証する（絶対条件 4）
pub struct LlamaServerProcess {
    child: Child,
    port: u16,
    model_path: PathBuf,
    binary_path: PathBuf,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    stopped: bool,
    #[cfg(windows)]
    _job_guard: Option<WindowsJobGuard>,
}

impl LlamaServerProcess {
    pub fn spawn(
        binary_path: PathBuf,
        model_path: PathBuf,
        context_size: u32,
        gpu_layers: Option<i32>,
    ) -> Result<Self, String> {
        let port = allocate_loopback_port()?;
        let mut cmd = Command::new(&binary_path);
        cmd.arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(port.to_string())
            .arg("-m")
            .arg(&model_path)
            .arg("-c")
            .arg(context_size.max(512).to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        if let Some(ngl) = gpu_layers {
            cmd.arg("-ngl").arg(ngl.to_string());
        }

        // macOS / Unix: 独立プロセスグループにして確実にグループごと終了可能にする
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setpgid(0, 0) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }

        // Windows: コンソールウィンドウのポップアップを抑止する
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|e| {
            format!(
                "llama-server の起動に失敗しました ({}): {e}",
                binary_path.display()
            )
        })?;

        #[cfg(windows)]
        let job_guard = WindowsJobGuard::attach_to_child(&child);

        // stderr をバックグラウンドで読み捨てつつ末尾ログを保持（パイプ詰まり防止＋エラー診断用）
        let stderr_tail = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_STDERR_LINES)));
        if let Some(stderr) = child.stderr.take() {
            let tail_clone = Arc::clone(&stderr_tail);
            thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    if let Ok(mut guard) = tail_clone.lock() {
                        if guard.len() >= MAX_STDERR_LINES {
                            guard.pop_front();
                        }
                        guard.push_back(line);
                    }
                }
            });
        }

        Ok(Self {
            child,
            port,
            model_path,
            binary_path,
            stderr_tail,
            stopped: false,
            #[cfg(windows)]
            _job_guard: job_guard,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn matches(&self, binary_path: &Path, model_path: &Path) -> bool {
        self.binary_path == binary_path && self.model_path == model_path
    }

    pub fn try_exit_status(&mut self) -> Option<String> {
        match self.child.try_wait() {
            Ok(Some(status)) => {
                self.stopped = true;
                Some(status.to_string())
            }
            Ok(None) => None,
            Err(e) => {
                self.stopped = true;
                Some(format!("状態取得エラー: {e}"))
            }
        }
    }

    pub fn recent_stderr(&self) -> String {
        self.stderr_tail
            .lock()
            .map(|buf| {
                buf.iter()
                    .rev()
                    .take(6)
                    .cloned()
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    }

    /// 子プロセスを確実に終了・回収する
    pub fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;

        if let Ok(Some(_)) = self.child.try_wait() {
            return;
        }

        #[cfg(unix)]
        {
            let pgid = -(self.child.id() as libc::pid_t);
            unsafe {
                let _ = libc::kill(pgid, libc::SIGTERM);
            }
            let deadline = Instant::now() + Duration::from_millis(1500);
            while Instant::now() < deadline {
                if let Ok(Some(_)) = self.child.try_wait() {
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
            unsafe {
                let _ = libc::kill(pgid, libc::SIGKILL);
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }

        #[cfg(not(unix))]
        {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Drop for LlamaServerProcess {
    fn drop(&mut self) {
        self.stop();
    }
}
