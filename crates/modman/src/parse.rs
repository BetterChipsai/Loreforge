//! Reading what Docker printed.

use serde::Deserialize;
use serde_json::Value;

/// The compose project this container belongs to, from its labels.
pub fn project_label(labels: &str) -> Option<String> {
    let labels: Value = serde_json::from_str(labels.trim()).ok()?;
    labels["com.docker.compose.project"].as_str().map(str::to_owned)
}

/// What `docker info` says about the daemon.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Info {
    pub server_version: Option<String>,
    /// An NVIDIA runtime, or GPUs that Docker discovered through CDI.
    pub gpu: bool,
}

pub fn info(text: &str) -> Option<Info> {
    let info: Value = serde_json::from_str(text.trim()).ok()?;
    let runtime = info["Runtimes"]
        .as_object()
        .is_some_and(|runtimes| runtimes.keys().any(|name| name.contains("nvidia")));
    let cdi = info["DiscoveredDevices"].as_array().is_some_and(|devices| {
        devices.iter().any(|device| {
            device["ID"]
                .as_str()
                .is_some_and(|id| id.starts_with("nvidia.com/gpu"))
        })
    });
    Some(Info {
        server_version: info["ServerVersion"].as_str().map(str::to_owned),
        gpu: runtime || cdi,
    })
}

/// One container of the project, as `docker compose ps` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Container {
    #[serde(rename = "Service")]
    pub service: String,
    /// `created`, `running`, `restarting`, `exited`, `paused`, `dead`, `removing`.
    #[serde(rename = "State")]
    pub state: String,
    /// Empty without a health check; else `starting`, `healthy` or `unhealthy`.
    #[serde(rename = "Health", default)]
    pub health: String,
}

/// `docker compose ps --format json`: one object per line (Compose 2.21 and later) or one array.
pub fn containers(text: &str) -> Option<Vec<Container>> {
    let text = text.trim();
    if text.is_empty() {
        return Some(Vec::new());
    }
    if text.starts_with('[') {
        return serde_json::from_str(text).ok();
    }
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// The last percentage in a progress line, such as `pulling 6e4c38e1172f...  45% ▕██  ▏ 4.1 GB`.
pub fn percent(line: &str) -> Option<u8> {
    let bytes = line.as_bytes();
    let mut found = None;
    for (i, _) in line.match_indices('%') {
        let digits = bytes[..i].iter().rev().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 || digits > 3 {
            continue;
        }
        if let Ok(value) = line[i - digits..i].parse::<u8>()
            && value <= 100
        {
            found = Some(value);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_project_comes_from_the_compose_label() {
        assert_eq!(
            project_label(r#"{"com.docker.compose.project":"loreforge","x":"y"}"#).as_deref(),
            Some("loreforge")
        );
        assert_eq!(project_label("null"), None);
        assert_eq!(project_label("{}"), None);
        assert_eq!(project_label("not json"), None);
    }

    #[test]
    fn a_gpu_is_an_nvidia_runtime_or_a_cdi_device() {
        let plain = r#"{"ServerVersion":"29.1.0","Runtimes":{"runc":{},"io.containerd.runc.v2":{}}}"#;
        assert_eq!(
            info(plain),
            Some(Info {
                server_version: Some("29.1.0".into()),
                gpu: false
            })
        );
        let runtime = r#"{"Runtimes":{"runc":{},"nvidia":{"path":"nvidia-container-runtime"}}}"#;
        assert!(info(runtime).is_some_and(|i| i.gpu));
        let cdi =
            r#"{"Runtimes":{"runc":{}},"DiscoveredDevices":[{"Source":"cdi","ID":"nvidia.com/gpu=0"}]}"#;
        assert!(info(cdi).is_some_and(|i| i.gpu));
        assert_eq!(info(""), None);
    }

    #[test]
    fn compose_ps_in_both_shapes() {
        let lines = "{\"Service\":\"rag\",\"State\":\"running\",\"Health\":\"healthy\",\"Name\":\"x\"}\n\
                     {\"Service\":\"rag-ollama\",\"State\":\"exited\",\"Health\":\"\"}\n";
        let array = r#"[{"Service":"rag","State":"running","Health":"healthy"},{"Service":"rag-ollama","State":"exited"}]"#;
        let expected = vec![
            Container {
                service: "rag".into(),
                state: "running".into(),
                health: "healthy".into(),
            },
            Container {
                service: "rag-ollama".into(),
                state: "exited".into(),
                health: String::new(),
            },
        ];
        assert_eq!(containers(lines), Some(expected.clone()));
        assert_eq!(containers(array), Some(expected));
        assert_eq!(containers(""), Some(Vec::new()));
        assert_eq!(containers("[]"), Some(Vec::new()));
        assert_eq!(containers("oops"), None);
    }

    #[test]
    fn percentages_in_progress_lines() {
        assert_eq!(
            percent("pulling 6e4c38e1172f...  45% ▕██  ▏ 4.1 GB/9.0 GB"),
            Some(45)
        );
        assert_eq!(percent("Fetching 30 files:  10%|█  | 3/30"), Some(10));
        assert_eq!(percent("100%"), Some(100));
        assert_eq!(percent("a 10% then 20%"), Some(20));
        assert_eq!(percent("1000% nonsense"), None);
        assert_eq!(percent("no number %"), None);
        assert_eq!(percent("#5 DONE 0.3s"), None);
    }
}
