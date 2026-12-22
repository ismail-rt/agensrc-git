//! Process execution with timeout, sanitized environment, and bounded output capture.

use crate::redact::sanitized_env;
use anyhow::Result;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct CommandPlan {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub timeout: Duration,
}

impl CommandPlan {
    pub fn display(&self) -> String {
        let mut s = self.program.clone();
        for a in &self.args {
            s.push(' ');
            if a.contains(' ') {
                s.push_str(&format!("'{a}'"));
            } else {
                s.push_str(a);
            }
        }
        s
    }
}

#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    /// Process could not be started (missing binary, permission).
    pub spawn_error: Option<String>,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
    /// Secret-looking environment variables that were withheld from the child.
    pub env_removed: Vec<String>,
}

pub trait CommandRunner {
    fn run(&self, plan: &CommandPlan) -> Outcome;
}

/// Maximum bytes of each stream kept (the tail; failures are at the end).
const CAP: usize = 4 * 1024 * 1024;

fn drain(
    mut r: impl Read + Send + 'static,
    buf: Arc<Mutex<Vec<u8>>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut chunk = [0u8; 16 * 1024];
        while let Ok(n) = r.read(&mut chunk) {
            if n == 0 {
                break;
            }
            let mut b = buf.lock().unwrap();
            b.extend_from_slice(&chunk[..n]);
            if b.len() > CAP * 2 {
                let cut = b.len() - CAP;
                b.drain(..cut);
            }
        }
    })
}

pub struct SystemRunner;

impl CommandRunner for SystemRunner {
    fn run(&self, plan: &CommandPlan) -> Outcome {
        let start = Instant::now();
        let (env, removed) = sanitized_env();
        let mut cmd = Command::new(&plan.program);
        cmd.args(&plan.args)
            .current_dir(&plan.cwd)
            .env_clear()
            .envs(env)
            .envs(plan.env.iter().cloned())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                return Outcome {
                    spawn_error: Some(e.to_string()),
                    env_removed: removed,
                    ..Default::default()
                }
            }
        };
        let out_buf = Arc::new(Mutex::new(Vec::new()));
        let err_buf = Arc::new(Mutex::new(Vec::new()));
        let t1 = drain(child.stdout.take().unwrap(), out_buf.clone());
        let t2 = drain(child.stderr.take().unwrap(), err_buf.clone());
        let mut timed_out = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break Some(s),
                Ok(None) => {
                    if start.elapsed() >= plan.timeout {
                        timed_out = true;
                        let _ = child.kill();
                        break child.wait().ok();
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
                Err(_) => break None,
            }
        };
        let _ = t1.join();
        let _ = t2.join();
        let to_s = |b: &Arc<Mutex<Vec<u8>>>| {
            let v = b.lock().unwrap();
            let start = v.len().saturating_sub(CAP);
            String::from_utf8_lossy(&v[start..]).to_string()
        };
        Outcome {
            exit_code: status.and_then(|s| s.code()),
            timed_out,
            spawn_error: None,
            stdout: to_s(&out_buf),
            stderr: to_s(&err_buf),
            duration_ms: start.elapsed().as_millis() as u64,
            env_removed: removed,
        }
    }
}

/// Scripted runner for tests: returns canned outcomes by matching the command line.
/// **Everything run through it is mocked**; evidence produced with it must not be reported as
/// verification of a real toolchain.
pub struct ScriptedRunner {
    pub script: Box<dyn Fn(&CommandPlan) -> Outcome + Send + Sync>,
    pub log: Mutex<Vec<String>>,
}

impl ScriptedRunner {
    pub fn new(f: impl Fn(&CommandPlan) -> Outcome + Send + Sync + 'static) -> Self {
        Self {
            script: Box::new(f),
            log: Mutex::new(Vec::new()),
        }
    }
}

impl CommandRunner for ScriptedRunner {
    fn run(&self, plan: &CommandPlan) -> Outcome {
        self.log.lock().unwrap().push(plan.display());
        (self.script)(plan)
    }
}

pub fn run_ok(
    runner: &dyn CommandRunner,
    program: &str,
    args: &[&str],
    cwd: &std::path::Path,
) -> Result<String> {
    let o = runner.run(&CommandPlan {
        program: program.into(),
        args: args.iter().map(|s| s.to_string()).collect(),
        cwd: cwd.to_path_buf(),
        env: vec![],
        timeout: Duration::from_secs(60),
    });
    if let Some(e) = o.spawn_error {
        anyhow::bail!("{program}: {e}");
    }
    if o.exit_code != Some(0) {
        anyhow::bail!(
            "{program} {} exited {:?}: {}",
            args.join(" "),
            o.exit_code,
            o.stderr.trim()
        );
    }
    Ok(o.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_out_and_kills() {
        let r = SystemRunner.run(&CommandPlan {
            program: "sleep".into(),
            args: vec!["5".into()],
            cwd: std::env::temp_dir(),
            env: vec![],
            timeout: Duration::from_millis(200),
        });
        assert!(r.timed_out);
        assert!(r.duration_ms < 3000);
    }

    #[test]
    fn missing_binary_is_a_spawn_error_not_a_pass() {
        let r = SystemRunner.run(&CommandPlan {
            program: "definitely-not-a-binary-xyz".into(),
            args: vec![],
            cwd: std::env::temp_dir(),
            env: vec![],
            timeout: Duration::from_secs(1),
        });
        assert!(r.spawn_error.is_some());
        assert_eq!(r.exit_code, None);
    }

    #[test]
    fn secret_env_is_withheld_from_the_child() {
        std::env::set_var("MY_FAKE_API_TOKEN", "s3cr3t-value-123456");
        let r = SystemRunner.run(&CommandPlan {
            program: "sh".into(),
            args: vec!["-c".into(), "echo \"[$MY_FAKE_API_TOKEN]\"".into()],
            cwd: std::env::temp_dir(),
            env: vec![],
            timeout: Duration::from_secs(5),
        });
        assert_eq!(r.stdout.trim(), "[]");
        assert!(r.env_removed.contains(&"MY_FAKE_API_TOKEN".to_string()));
        std::env::remove_var("MY_FAKE_API_TOKEN");
    }
}
