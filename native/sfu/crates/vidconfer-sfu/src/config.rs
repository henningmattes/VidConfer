//! Command line and environment. Every option has an environment fallback; flags win.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

pub const USAGE: &str = "\
usage: vidconfer-sfu [options]
  --media IP:PORT            UDP media bind (env SFU_MEDIA, default 127.0.0.1:4421)
  --public-ip IP             announced host candidate IP (env SFU_PUBLIC_IP; required if
                             --media binds 0.0.0.0 or ::)
  --control IP:PORT          loopback control listener (env SFU_CONTROL, default 127.0.0.1:4422)
  --control-secret-file PATH control bearer secret file; else $CREDENTIALS_DIRECTORY/sfu-secret,
                             else env SFU_CONTROL_SECRET (>= 32 characters, required)
  --max-sessions N           sessions per process (env SFU_MAX_SESSIONS, default 60)
  --max-room-size N          sessions per room (env SFU_MAX_ROOM_SIZE, default 30)
  --max-ingress-kbps N       incoming media per session (env SFU_MAX_INGRESS_KBPS, default 5000)
  --debug                    expose GET /debug/stats (bearer required)
  --inspect                  also GET /debug/inspect: keeps frame samples (tests only)";

pub const MIN_SECRET_LEN: usize = 32;

/// The control secret. Never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: &str) -> Result<Secret, String> {
        let s = s.trim();
        if s.chars().count() < MIN_SECRET_LEN {
            return Err(format!(
                "the control secret must be at least {MIN_SECRET_LEN} characters"
            ));
        }
        if !s.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
            return Err("the control secret must be printable ASCII without spaces".into());
        }
        Ok(Secret(s.to_string()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    /// Address the UDP media socket binds to.
    pub media_bind: SocketAddr,
    /// Address announced to browsers as the single host candidate.
    pub media_public: SocketAddr,
    /// Loopback address of the control listener.
    pub control_bind: SocketAddr,
    pub secret: Secret,
    pub max_sessions: usize,
    pub max_room_size: usize,
    pub max_ingress_kbps: u64,
    /// Expose `/debug/stats`.
    pub debug: bool,
    /// Record what the SFU can see of forwarded frames (`/debug/inspect`). Test only.
    pub inspect: bool,
}

fn number<T>(name: &str, v: &str, min: T, max: T) -> Result<T, String>
where
    T: std::str::FromStr + PartialOrd + fmt::Display,
{
    let n: T = v
        .trim()
        .parse()
        .map_err(|_| format!("{name}: not a number: {v}"))?;
    if n < min || n > max {
        return Err(format!("{name}: must be between {min} and {max}"));
    }
    Ok(n)
}

impl Config {
    /// Parses `args` (without the program name). `env` looks up environment variables;
    /// `read_file` reads the secret file.
    pub fn parse(
        args: impl IntoIterator<Item = String>,
        env: impl Fn(&str) -> Option<String>,
        read_file: impl Fn(&Path) -> std::io::Result<String>,
    ) -> Result<Config, String> {
        let mut media: Option<String> = None;
        let mut public_ip: Option<String> = None;
        let mut control: Option<String> = None;
        let mut secret_file: Option<PathBuf> = None;
        let mut max_sessions: Option<String> = None;
        let mut max_room_size: Option<String> = None;
        let mut max_ingress: Option<String> = None;
        let mut debug = false;
        let mut inspect = false;

        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let (flag, inline) = match arg.split_once('=') {
                Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
                _ => (arg.clone(), None),
            };
            let mut value = || -> Result<String, String> {
                match inline.clone() {
                    Some(v) => Ok(v),
                    None => args.next().ok_or(format!("{flag} needs a value")),
                }
            };
            match flag.as_str() {
                "--media" => media = Some(value()?),
                "--public-ip" => public_ip = Some(value()?),
                "--control" => control = Some(value()?),
                "--control-secret-file" => secret_file = Some(PathBuf::from(value()?)),
                "--max-sessions" => max_sessions = Some(value()?),
                "--max-room-size" => max_room_size = Some(value()?),
                "--max-ingress-kbps" => max_ingress = Some(value()?),
                "--debug" if inline.is_none() => debug = true,
                "--inspect" if inline.is_none() => {
                    debug = true;
                    inspect = true;
                }
                _ => return Err(format!("unknown option {arg}")),
            }
        }

        let env = |k: &str| env(k).filter(|v| !v.trim().is_empty());
        let media = media.or_else(|| env("SFU_MEDIA"));
        let public_ip = public_ip.or_else(|| env("SFU_PUBLIC_IP"));
        let control = control.or_else(|| env("SFU_CONTROL"));
        let max_sessions = max_sessions.or_else(|| env("SFU_MAX_SESSIONS"));
        let max_room_size = max_room_size.or_else(|| env("SFU_MAX_ROOM_SIZE"));
        let max_ingress = max_ingress.or_else(|| env("SFU_MAX_INGRESS_KBPS"));

        let media_bind: SocketAddr = match media {
            Some(v) => v
                .trim()
                .parse()
                .map_err(|_| format!("--media: not an IP:PORT: {v}"))?,
            None => "127.0.0.1:4421".parse().unwrap(),
        };
        let public_ip: Option<IpAddr> = match public_ip {
            Some(v) => Some(
                v.trim()
                    .parse()
                    .map_err(|_| format!("--public-ip: not an IP address: {v}"))?,
            ),
            None => None,
        };
        let media_public = SocketAddr::new(public_ip.unwrap_or(media_bind.ip()), media_bind.port());
        if media_public.ip().is_unspecified() {
            return Err(
                "--public-ip is required when --media binds to an unspecified address".into(),
            );
        }
        if media_bind.port() == 0 {
            return Err("--media needs a fixed port".into());
        }

        let control_bind: SocketAddr = match control {
            Some(v) => v
                .trim()
                .parse()
                .map_err(|_| format!("--control: not an IP:PORT: {v}"))?,
            None => "127.0.0.1:4422".parse().unwrap(),
        };
        if !control_bind.ip().is_loopback() {
            return Err("--control must be a loopback address (127.0.0.0/8 or ::1)".into());
        }

        let secret_text = if let Some(path) = secret_file {
            read_file(&path).map_err(|e| {
                format!("--control-secret-file: cannot read {}: {e}", path.display())
            })?
        } else if let Some(text) = env("CREDENTIALS_DIRECTORY")
            .map(|d| PathBuf::from(d).join("sfu-secret"))
            .and_then(|p| read_file(&p).ok())
        {
            text
        } else if let Some(s) = env("SFU_CONTROL_SECRET") {
            s
        } else {
            return Err("no control secret: use --control-secret-file, systemd LoadCredential=sfu-secret or SFU_CONTROL_SECRET".into());
        };
        let secret = Secret::new(&secret_text)?;

        let max_sessions = match max_sessions {
            Some(v) => number("--max-sessions", &v, 1, 100_000)?,
            None => 60,
        };
        let max_room_size = match max_room_size {
            Some(v) => number("--max-room-size", &v, 1, 10_000)?,
            None => 30,
        };
        let max_ingress_kbps = match max_ingress {
            Some(v) => number("--max-ingress-kbps", &v, 1, 10_000_000)?,
            None => 5000,
        };

        Ok(Config {
            media_bind,
            media_public,
            control_bind,
            secret,
            max_sessions,
            max_room_size,
            max_ingress_kbps,
            debug,
            inspect,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const SECRET: &str = "0123456789abcdef0123456789abcdef";

    fn parse(
        args: &[&str],
        env: &[(&str, &str)],
        files: &[(&str, &str)],
    ) -> Result<Config, String> {
        let env: HashMap<String, String> = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let files: HashMap<PathBuf, String> = files
            .iter()
            .map(|(k, v)| (PathBuf::from(k), v.to_string()))
            .collect();
        Config::parse(
            args.iter().map(|s| s.to_string()),
            |k| env.get(k).cloned(),
            |p| {
                files
                    .get(p)
                    .cloned()
                    .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
            },
        )
    }

    #[test]
    fn defaults_with_env_secret() {
        let c = parse(&[], &[("SFU_CONTROL_SECRET", SECRET)], &[]).unwrap();
        assert_eq!(c.media_bind, "127.0.0.1:4421".parse().unwrap());
        assert_eq!(c.media_public, "127.0.0.1:4421".parse().unwrap());
        assert_eq!(c.control_bind, "127.0.0.1:4422".parse().unwrap());
        assert_eq!(c.secret.expose(), SECRET);
        assert_eq!(
            (c.max_sessions, c.max_room_size, c.max_ingress_kbps),
            (60, 30, 5000)
        );
        assert!(!c.debug && !c.inspect);
        assert_eq!(format!("{:?}", c.secret), "Secret(..)");
        assert!(!format!("{c:?}").contains(SECRET));
    }

    #[test]
    fn flags_win_over_env() {
        let env = [
            ("SFU_MEDIA", "0.0.0.0:5000"),
            ("SFU_PUBLIC_IP", "203.0.113.7"),
            ("SFU_CONTROL", "127.0.0.2:6000"),
            ("SFU_MAX_SESSIONS", "10"),
            ("SFU_MAX_ROOM_SIZE", "5"),
            ("SFU_MAX_INGRESS_KBPS", "100"),
            ("SFU_CONTROL_SECRET", SECRET),
        ];
        let c = parse(&[], &env, &[]).unwrap();
        assert_eq!(c.media_bind, "0.0.0.0:5000".parse().unwrap());
        assert_eq!(c.media_public, "203.0.113.7:5000".parse().unwrap());
        assert_eq!(c.control_bind, "127.0.0.2:6000".parse().unwrap());
        assert_eq!(
            (c.max_sessions, c.max_room_size, c.max_ingress_kbps),
            (10, 5, 100)
        );

        let c = parse(
            &[
                "--media",
                "[::]:4421",
                "--public-ip=2001:db8::1",
                "--control",
                "[::1]:4422",
                "--max-sessions",
                "7",
                "--max-room-size=3",
                "--max-ingress-kbps",
                "900",
                "--inspect",
            ],
            &env,
            &[],
        )
        .unwrap();
        assert_eq!(c.media_public, "[2001:db8::1]:4421".parse().unwrap());
        assert_eq!(c.control_bind, "[::1]:4422".parse().unwrap());
        assert_eq!(
            (c.max_sessions, c.max_room_size, c.max_ingress_kbps),
            (7, 3, 900)
        );
        assert!(c.debug && c.inspect);
    }

    #[test]
    fn secret_sources_in_order() {
        let file = ("/run/secret", "  fileSecret0123456789abcdef0123456789\n");
        let cred = ("/creds/sfu-secret", "credSecret0123456789abcdef0123456789");
        let env = [
            ("CREDENTIALS_DIRECTORY", "/creds"),
            ("SFU_CONTROL_SECRET", SECRET),
        ];
        let c = parse(
            &["--control-secret-file", "/run/secret"],
            &env,
            &[file, cred],
        )
        .unwrap();
        assert_eq!(c.secret.expose(), "fileSecret0123456789abcdef0123456789");
        let c = parse(&[], &env, &[file, cred]).unwrap();
        assert_eq!(c.secret.expose(), "credSecret0123456789abcdef0123456789");
        // Credentials directory without the file: fall back to the environment.
        let c = parse(&[], &env, &[]).unwrap();
        assert_eq!(c.secret.expose(), SECRET);
        // An explicit file that cannot be read is an error, not a fallback.
        assert!(parse(&["--control-secret-file", "/missing"], &env, &[]).is_err());
        assert!(
            parse(&[], &[], &[])
                .unwrap_err()
                .contains("no control secret")
        );
    }

    #[test]
    fn rejects_bad_configuration() {
        let env = [("SFU_CONTROL_SECRET", SECRET)];
        let short = [("SFU_CONTROL_SECRET", "too-short-secret")];
        assert!(parse(&[], &short, &[]).unwrap_err().contains("at least 32"));
        let spaced = [("SFU_CONTROL_SECRET", "0123456789abcdef 0123456789abcdef")];
        assert!(parse(&[], &spaced, &[]).is_err());
        assert!(
            parse(&["--control", "0.0.0.0:4422"], &env, &[])
                .unwrap_err()
                .contains("loopback")
        );
        assert!(parse(&["--control", "192.168.1.2:4422"], &env, &[]).is_err());
        assert!(
            parse(&["--media", "0.0.0.0:4421"], &env, &[])
                .unwrap_err()
                .contains("--public-ip")
        );
        assert!(
            parse(
                &["--media", "0.0.0.0:4421", "--public-ip", "0.0.0.0"],
                &env,
                &[]
            )
            .is_err()
        );
        assert!(parse(&["--max-sessions", "0"], &env, &[]).is_err());
        assert!(parse(&["--max-room-size", "x"], &env, &[]).is_err());
        assert!(parse(&["--max-ingress-kbps"], &env, &[]).is_err());
        assert!(parse(&["--http", "127.0.0.1:1"], &env, &[]).is_err());
        assert!(parse(&["--web-dir", "x"], &env, &[]).is_err());
        assert!(parse(&["--debug=1"], &env, &[]).is_err());
    }
}
