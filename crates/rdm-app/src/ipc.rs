//! The app side of the local channel: one JSON line in, one out.

use rdm_ipc::{Reply, Request};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

/// A request and where to send the answer.
pub type Incoming = (Request, oneshot::Sender<Reply>);

/// Starts listening. Fails if another RDM already listens.
pub fn serve(tx: mpsc::UnboundedSender<Incoming>) -> std::io::Result<()> {
    imp::serve(tx)
}

async fn handle<S: AsyncRead + AsyncWrite + Unpin>(stream: S, tx: mpsc::UnboundedSender<Incoming>) {
    let (r, mut w) = tokio::io::split(stream);
    let mut lines = BufReader::new(r).lines();
    let reply = match tokio::time::timeout(std::time::Duration::from_secs(10), lines.next_line()).await {
        Ok(Ok(Some(line))) => match serde_json::from_str::<Request>(&line) {
            Ok(req) => {
                let (otx, orx) = oneshot::channel();
                if tx.send((req, otx)).is_err() {
                    Reply::err("RDM is closing")
                } else {
                    orx.await.unwrap_or_else(|_| Reply::err("no answer"))
                }
            }
            Err(e) => Reply::err(format!("bad request: {e}")),
        },
        _ => return,
    };
    let mut out = serde_json::to_string(&reply).unwrap_or_else(|_| "{}".into());
    out.push('\n');
    let _ = w.write_all(out.as_bytes()).await;
    let _ = w.flush().await;
}

#[cfg(windows)]
mod imp {
    use super::*;
    use tokio::net::windows::named_pipe::ServerOptions;

    pub fn serve(tx: mpsc::UnboundedSender<Incoming>) -> std::io::Result<()> {
        let name = rdm_ipc::endpoint();
        let mut server = ServerOptions::new().first_pipe_instance(true).create(&name)?;
        tokio::spawn(async move {
            loop {
                if server.connect().await.is_err() {
                    continue;
                }
                let connected = server;
                server = match ServerOptions::new().create(&name) {
                    Ok(s) => s,
                    Err(_) => break,
                };
                tokio::spawn(handle(connected, tx.clone()));
            }
        });
        Ok(())
    }
}

#[cfg(unix)]
mod imp {
    use super::*;
    use tokio::net::UnixListener;

    pub fn serve(tx: mpsc::UnboundedSender<Incoming>) -> std::io::Result<()> {
        let path = rdm_ipc::endpoint();
        if path.exists() {
            if std::os::unix::net::UnixStream::connect(&path).is_ok() {
                return Err(std::io::ErrorKind::AddrInUse.into());
            }
            let _ = std::fs::remove_file(&path);
        }
        let listener = UnixListener::bind(&path)?;
        tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                tokio::spawn(handle(s, tx.clone()));
            }
        });
        Ok(())
    }
}
