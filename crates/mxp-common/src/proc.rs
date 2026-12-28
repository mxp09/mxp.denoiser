//! Un único sitio donde se lanzan procesos externos (ffmpeg, ffprobe, etc.).
//!
//! `run` lee la salida línea a línea, se puede cancelar desde otro hilo y
//! garantiza que no queda nada huérfano: cada proceso vive en un grupo de
//! Windows (Job Object) que muere entero al cancelar o al cerrarse la app.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};

use crate::platform::{self, ProcessGroup};

/// Error con el que termina todo trabajo cancelado por el usuario.
pub const CANCELLED: &str = "cancelado";

#[derive(Default)]
struct State {
    cancelled: bool,
    groups: Vec<Arc<ProcessGroup>>,
}

/// Cancelación compartida entre la cola y el trabajo en curso.
#[derive(Clone, Default)]
pub struct Cancel(Arc<Mutex<State>>);

impl Cancel {
    pub fn cancel(&self) {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        s.cancelled = true;
        for g in s.groups.drain(..) {
            g.kill();
        }
    }

    pub fn is_set(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).cancelled
    }

    /// `Err(CANCELLED)` si ya se canceló: para cortar entre paso y paso.
    pub fn check(&self) -> Result<(), String> {
        if self.is_set() {
            Err(CANCELLED.into())
        } else {
            Ok(())
        }
    }

    /// Registra el proceso nuevo bajo el mismo cerrojo: una cancelación que
    /// llegó justo antes de arrancar tampoco se pierde.
    fn attach(&self, group: Arc<ProcessGroup>) {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if s.cancelled {
            group.kill();
        } else {
            s.groups.push(group);
        }
    }

    fn detach(&self, group: &Arc<ProcessGroup>) {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        s.groups.retain(|g| !Arc::ptr_eq(g, group));
    }
}

pub struct Exit {
    pub ok: bool,
    pub code: Option<i32>,
    /// Últimas líneas que nadie reconoció como progreso: ahí suele estar el error.
    pub tail: Vec<String>,
}

const TAIL: usize = 40;

fn pump(r: impl Read + Send + 'static, tx: mpsc::Sender<String>) {
    std::thread::spawn(move || {
        let mut r = BufReader::new(r);
        let mut buf = Vec::new();
        // read_until y no lines(): bytes no UTF-8 no deben cortar la lectura.
        while matches!(r.read_until(b'\n', &mut buf), Ok(n) if n > 0) {
            let line = String::from_utf8_lossy(&buf).trim_end().to_string();
            buf.clear();
            if tx.send(line).is_err() {
                break;
            }
        }
    });
}

/// Ejecuta hasta el final. `on_line` recibe cada línea (stdout y stderr) y
/// devuelve `true` si la ha entendido; las demás quedan en `tail`.
/// Devuelve `Err` solo si no arrancó o se canceló.
pub fn run(
    cmd: &mut Command,
    cancel: &Cancel,
    on_line: &mut dyn FnMut(&str) -> bool,
) -> Result<Exit, String> {
    cancel.check()?;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    platform::hide_console(cmd);
    let mut child = cmd.spawn().map_err(|e| platform::explain_spawn_error(&e))?;
    let group = Arc::new(ProcessGroup::adopt(&child));
    cancel.attach(Arc::clone(&group));

    let (tx, rx) = mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        pump(stdout, tx.clone());
    }
    if let Some(stderr) = child.stderr.take() {
        pump(stderr, tx.clone());
    }
    drop(tx);
    let mut tail = VecDeque::new();
    for line in rx {
        if !on_line(&line) && !line.is_empty() {
            if tail.len() == TAIL {
                tail.pop_front();
            }
            tail.push_back(line);
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    cancel.detach(&group);
    cancel.check()?;
    Ok(Exit {
        ok: status.success(),
        code: status.code(),
        tail: tail.into(),
    })
}

/// Carpeta temporal aislada que se borra sola al salir de ámbito.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(prefix: &str) -> Result<Self, String> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        loop {
            let p = std::env::temp_dir().join(format!(
                "mxp_{prefix}_{}_{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            // create_dir y no create_dir_all: garantiza siempre una carpeta nueva y vacía.
            match std::fs::create_dir(&p) {
                Ok(()) => return Ok(TempDir(p)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("no se puede usar la carpeta temporal: {e}")),
            }
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[cfg(windows)]
    fn cmd(line: &str) -> Command {
        let mut c = Command::new("cmd");
        c.args(["/C", line]);
        c
    }

    #[cfg(not(windows))]
    fn cmd(line: &str) -> Command {
        let mut c = Command::new("sh");
        c.args(["-c", line]);
        c
    }

    #[test]
    fn lines_and_tail() {
        let mut seen = vec![];
        #[cfg(windows)]
        let script = "echo P 1& echo otra& echo fallo 1>&2& exit 3";
        #[cfg(not(windows))]
        let script = "echo 'P 1'; echo otra; echo fallo >&2; exit 3";
        let e = run(&mut cmd(script), &Cancel::default(), &mut |l| {
            seen.push(l.to_string());
            l.starts_with('P')
        })
        .unwrap();
        assert_eq!((e.ok, e.code), (false, Some(3)));
        assert_eq!(seen.len(), 3);
        assert!(!e.tail.iter().any(|l| l.starts_with('P')) && e.tail.len() == 2);
    }

    #[test]
    fn cancel_kills_grandchildren_too() {
        let c = Cancel::default();
        let c2 = c.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(700));
            c2.cancel();
        });
        let t = Instant::now();
        // cmd -> ping: si el nieto siguiera vivo, la tubería no se cerraría.
        #[cfg(windows)]
        let script = "ping -n 30 127.0.0.1";
        #[cfg(not(windows))]
        let script = "sleep 30";
        assert_eq!(
            run(&mut cmd(script), &c, &mut |_| true).err().unwrap(),
            CANCELLED
        );
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn cancel_before_start_does_not_run() {
        let c = Cancel::default();
        c.cancel();
        assert_eq!(
            run(&mut cmd("echo hola"), &c, &mut |_| true).err().unwrap(),
            CANCELLED
        );
    }

    #[test]
    fn temp_dir_creates_unique_dirs_and_cleans_up() {
        let p1;
        let p2;
        {
            let d1 = TempDir::new("unit").unwrap();
            let d2 = TempDir::new("unit").unwrap();
            p1 = d1.0.clone();
            p2 = d2.0.clone();
            assert_ne!(p1, p2);
            assert!(p1.is_dir());
            assert!(p2.is_dir());
        }
        assert!(!p1.exists());
        assert!(!p2.exists());
    }

    #[test]
    fn shared_cancel_tracks_concurrent_runs() {
        let c = Cancel::default();
        let c1 = c.clone();
        let c2 = c.clone();

        #[cfg(windows)]
        let script = "ping -n 30 127.0.0.1";
        #[cfg(not(windows))]
        let script = "sleep 30";

        let h1 = std::thread::spawn(move || run(&mut cmd(script), &c1, &mut |_| true));
        let h2 = std::thread::spawn(move || {
            #[cfg(windows)]
            let fast = "echo done";
            #[cfg(not(windows))]
            let fast = "echo done";
            run(&mut cmd(fast), &c2, &mut |_| true)
        });

        // Wait for fast run to finish and detach without clearing the long run.
        let r2 = h2.join().unwrap();
        assert!(r2.unwrap().ok);
        std::thread::sleep(Duration::from_millis(200));
        c.cancel();

        let t = Instant::now();
        assert_eq!(h1.join().unwrap().err().unwrap(), CANCELLED);
        assert!(t.elapsed() < Duration::from_secs(5));
    }
}
