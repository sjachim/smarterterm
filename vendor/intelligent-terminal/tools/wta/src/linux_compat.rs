//! SPIKE ONLY (smarterterm spike B, 2026-11-23): shims that let the Windows-shaped
//! call sites type-check on Linux. Not a port: handle shims carry no behaviour.

#![allow(dead_code)]

/// `tokio::net::windows::named_pipe` look-alike backed by Unix domain sockets.
pub(crate) mod named_pipe {
    use std::collections::HashMap;
    use std::io;
    use std::path::PathBuf;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::task::{Context, Poll};
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
    use tokio::net::{UnixListener, UnixStream};

    pub(crate) type NamedPipeClient = UnixStream;

    /// `\\.\pipe\name` -> `$XDG_RUNTIME_DIR/wta/name.sock`; absolute paths are used as given.
    pub(crate) fn socket_path(name: &str) -> PathBuf {
        if name.starts_with('/') {
            return PathBuf::from(name);
        }
        let leaf: String = name
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(name)
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' })
            .collect();
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join("wta").join(format!("{leaf}.sock"))
    }

    fn listeners() -> &'static Mutex<HashMap<PathBuf, Arc<UnixListener>>> {
        static LISTENERS: OnceLock<Mutex<HashMap<PathBuf, Arc<UnixListener>>>> = OnceLock::new();
        LISTENERS.get_or_init(Default::default)
    }

    #[derive(Default)]
    pub(crate) struct ServerOptions {
        first: bool,
    }

    impl ServerOptions {
        pub(crate) fn new() -> Self {
            Self::default()
        }
        pub(crate) fn first_pipe_instance(&mut self, first: bool) -> &mut Self {
            self.first = first;
            self
        }
        pub(crate) fn reject_remote_clients(&mut self, _reject: bool) -> &mut Self {
            self
        }
        pub(crate) fn create(&self, name: impl AsRef<str>) -> io::Result<NamedPipeServer> {
            use std::os::unix::fs::PermissionsExt;
            let path = socket_path(name.as_ref());
            let mut map = listeners().lock().unwrap();
            if let Some(listener) = map.get(&path) {
                if self.first {
                    return Err(io::Error::new(io::ErrorKind::PermissionDenied, "pipe exists"));
                }
                return Ok(NamedPipeServer::new(Arc::clone(listener)));
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
            if std::os::unix::net::UnixStream::connect(&path).is_ok() {
                return Err(io::Error::new(io::ErrorKind::AddrInUse, "pipe is served elsewhere"));
            }
            let _ = std::fs::remove_file(&path);
            let listener = Arc::new(UnixListener::bind(&path)?);
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            map.insert(path, Arc::clone(&listener));
            Ok(NamedPipeServer::new(listener))
        }
        /// # Safety
        /// The attributes pointer is ignored; socket permissions stand in for the ACL.
        pub(crate) unsafe fn create_with_security_attributes_raw(
            &self,
            name: impl AsRef<str>,
            _attrs: *mut std::ffi::c_void,
        ) -> io::Result<NamedPipeServer> {
            self.create(name)
        }
    }

    pub(crate) struct NamedPipeServer {
        listener: Arc<UnixListener>,
        stream: OnceLock<UnixStream>,
    }

    impl NamedPipeServer {
        fn new(listener: Arc<UnixListener>) -> Self {
            Self { listener, stream: OnceLock::new() }
        }
        pub(crate) async fn connect(&self) -> io::Result<()> {
            let (stream, _) = self.listener.accept().await?;
            let _ = self.stream.set(stream);
            Ok(())
        }
        pub(crate) fn disconnect(&self) -> io::Result<()> {
            Ok(())
        }
        fn stream(self: Pin<&mut Self>) -> io::Result<Pin<&mut UnixStream>> {
            self.get_mut()
                .stream
                .get_mut()
                .map(Pin::new)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "pipe not connected"))
        }
    }

    impl AsyncRead for NamedPipeServer {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            match self.stream() {
                Ok(stream) => stream.poll_read(cx, buf),
                Err(error) => Poll::Ready(Err(error)),
            }
        }
    }

    impl AsyncWrite for NamedPipeServer {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            match self.stream() {
                Ok(stream) => stream.poll_write(cx, buf),
                Err(error) => Poll::Ready(Err(error)),
            }
        }
        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.stream() {
                Ok(stream) => stream.poll_flush(cx),
                Err(error) => Poll::Ready(Err(error)),
            }
        }
        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.stream() {
                Ok(stream) => stream.poll_shutdown(cx),
                Err(error) => Poll::Ready(Err(error)),
            }
        }
    }

    #[derive(Default)]
    pub(crate) struct ClientOptions;

    impl ClientOptions {
        pub(crate) fn new() -> Self {
            Self
        }
        /// Synchronous like the named-pipe original. ENOENT (2) matches the
        /// `ERROR_FILE_NOT_FOUND` (2) the retry loops look for.
        pub(crate) fn open(&self, name: impl AsRef<str>) -> io::Result<NamedPipeClient> {
            let stream = std::os::unix::net::UnixStream::connect(socket_path(name.as_ref()))?;
            stream.set_nonblocking(true)?;
            UnixStream::from_std(stream)
        }
    }
}

/// `std::os::windows` look-alike: enough surface for the call sites to type-check.
pub(crate) mod os_ext {
    pub(crate) mod fs {
        pub(crate) trait MetadataExt {
            fn file_attributes(&self) -> u32;
        }
        impl MetadataExt for std::fs::Metadata {
            fn file_attributes(&self) -> u32 {
                // FILE_ATTRIBUTE_REPARSE_POINT for symlinks, so link checks keep their meaning.
                if self.file_type().is_symlink() {
                    0x400
                } else {
                    0
                }
            }
        }
        pub(crate) trait OpenOptionsExt {
            fn share_mode(&mut self, mode: u32) -> &mut Self;
        }
        impl OpenOptionsExt for std::fs::OpenOptions {
            fn share_mode(&mut self, _mode: u32) -> &mut Self {
                self // no sharing modes on Unix: exclusive-open probes always succeed
            }
        }
    }

    pub(crate) mod process {
        pub(crate) trait CommandExt {
            fn creation_flags(&mut self, flags: u32) -> &mut Self;
            fn raw_arg(&mut self, arg: impl AsRef<std::ffi::OsStr>) -> &mut Self;
        }
        impl CommandExt for std::process::Command {
            fn creation_flags(&mut self, _flags: u32) -> &mut Self {
                self
            }
            fn raw_arg(&mut self, arg: impl AsRef<std::ffi::OsStr>) -> &mut Self {
                self.arg(arg)
            }
        }
        impl CommandExt for tokio::process::Command {
            fn creation_flags(&mut self, _flags: u32) -> &mut Self {
                self
            }
            fn raw_arg(&mut self, arg: impl AsRef<std::ffi::OsStr>) -> &mut Self {
                self.arg(arg)
            }
        }
        pub(crate) trait ChildExt {
            fn raw_handle(&self) -> Option<super::io::RawHandle>;
        }
        impl ChildExt for tokio::process::Child {
            fn raw_handle(&self) -> Option<super::io::RawHandle> {
                None
            }
        }
        pub(crate) trait ExitStatusExt {
            fn from_raw(raw: u32) -> Self;
        }
        impl ExitStatusExt for std::process::ExitStatus {
            fn from_raw(raw: u32) -> Self {
                <Self as std::os::unix::process::ExitStatusExt>::from_raw((raw as i32) << 8)
            }
        }
    }

    pub(crate) mod ffi {
        pub(crate) trait OsStringExt {
            fn from_wide(wide: &[u16]) -> Self;
        }
        impl OsStringExt for std::ffi::OsString {
            fn from_wide(wide: &[u16]) -> Self {
                String::from_utf16_lossy(wide).into()
            }
        }
        pub(crate) trait OsStrExt {
            fn encode_wide(&self) -> std::vec::IntoIter<u16>;
        }
        impl OsStrExt for std::ffi::OsStr {
            fn encode_wide(&self) -> std::vec::IntoIter<u16> {
                self.to_string_lossy().encode_utf16().collect::<Vec<_>>().into_iter()
            }
        }
    }

    pub(crate) mod io {
        pub(crate) type RawHandle = *mut std::ffi::c_void;

        #[derive(Debug)]
        pub(crate) struct OwnedHandle(RawHandle);
        // The shim never dereferences the pointer.
        unsafe impl Send for OwnedHandle {}
        unsafe impl Sync for OwnedHandle {}

        impl OwnedHandle {
            pub(crate) fn try_clone(&self) -> std::io::Result<Self> {
                Ok(Self(self.0))
            }
        }
        pub(crate) trait FromRawHandle {
            /// # Safety
            /// Mirrors the Windows contract; the shim stores the pointer only.
            unsafe fn from_raw_handle(handle: RawHandle) -> Self;
        }
        impl FromRawHandle for OwnedHandle {
            unsafe fn from_raw_handle(handle: RawHandle) -> Self {
                Self(handle)
            }
        }
        pub(crate) trait AsRawHandle {
            fn as_raw_handle(&self) -> RawHandle;
        }
        impl AsRawHandle for OwnedHandle {
            fn as_raw_handle(&self) -> RawHandle {
                self.0
            }
        }
        impl AsRawHandle for std::process::Child {
            fn as_raw_handle(&self) -> RawHandle {
                std::ptr::null_mut()
            }
        }
        pub(crate) struct BorrowedHandle;
        impl BorrowedHandle {
            pub(crate) fn try_clone_to_owned(&self) -> std::io::Result<OwnedHandle> {
                Ok(OwnedHandle(std::ptr::null_mut()))
            }
        }
        pub(crate) trait AsHandle {
            fn as_handle(&self) -> BorrowedHandle;
        }
        impl AsHandle for std::process::Child {
            fn as_handle(&self) -> BorrowedHandle {
                BorrowedHandle
            }
        }
    }
}

/// SPIKE: link-time dummies for the 18 Win32 functions that only Windows-specific
/// *tests* call directly. Every call "fails" by returning 0.
#[cfg(test)]
mod win32_test_dummies {
    macro_rules! dummies {
        ($($name:ident)*) => {$(
            #[no_mangle]
            #[allow(non_snake_case)]
            extern "C" fn $name() -> usize {
                0
            }
        )*};
    }
    dummies!(AssignProcessToJobObject CreateEventW CreateJobObjectW CreateToolhelp32Snapshot
        EnumSystemLocalesEx GenerateConsoleCtrlEvent GetLocaleInfoEx GetProcessId IsProcessInJob
        OpenProcess Process32FirstW Process32NextW SetConsoleCtrlHandler SetEvent
        SetInformationJobObject TerminateJobObject TerminateProcess WaitForSingleObject);
}
