use std::error::Error;
use std::time::Instant;

use crate::ipc::server::{
    bind_daemon_socket, ensure_runtime_directory, runtime_socket_path, serve,
};

pub fn run() -> Result<(), Box<dyn Error>> {
    let socket_path = runtime_socket_path()?;
    let runtime_root = socket_path
        .parent()
        .and_then(|directory| directory.parent())
        .ok_or_else(|| std::io::Error::other("invalid XDG runtime socket path"))?;
    ensure_runtime_directory(runtime_root)?;
    let listener = bind_daemon_socket(&socket_path)?;
    serve(listener, Instant::now(), &socket_path)?;
    Ok(())
}
