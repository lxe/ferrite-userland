use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredHost {
    pub id: String,
    pub name: String,
    pub hostname: String,
    pub addresses: Vec<String>,
    pub port: u16,
    pub protocols: Vec<String>,
    pub source: String,
    pub last_seen: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShareEntry {
    pub name: String,
    pub comment: String,
    pub share_type: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MountConfig {
    pub id: String,
    pub label: String,
    pub host: String,
    #[serde(default = "default_smb_port")]
    pub port: u16,
    pub share: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub domain: String,
    #[serde(default = "default_true")]
    pub guest: bool,
    #[serde(default = "default_true")]
    pub auto_mount: bool,
    #[serde(default)]
    pub mount_point: String,
}

fn default_smb_port() -> u16 {
    445
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MountStatus {
    pub id: String,
    pub label: String,
    pub host: String,
    pub port: u16,
    pub share: String,
    pub mount_point: String,
    pub mounted: bool,
    pub auto_mount: bool,
    pub saved: bool,
    pub dialect: String,
    pub encrypted: bool,
    pub compression: bool,
    pub guest: bool,
    pub username: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RpcRequest {
    Ping,
    Discover {
        #[serde(default)]
        refresh: bool,
    },
    ListShares {
        host: String,
        #[serde(default = "default_smb_port")]
        port: u16,
        #[serde(default)]
        username: String,
        #[serde(default)]
        password: String,
        #[serde(default)]
        domain: String,
        #[serde(default = "default_true")]
        guest: bool,
    },
    ListMounts,
    Mount {
        host: String,
        #[serde(default = "default_smb_port")]
        port: u16,
        share: String,
        #[serde(default)]
        label: String,
        #[serde(default)]
        username: String,
        #[serde(default)]
        password: String,
        #[serde(default)]
        domain: String,
        #[serde(default = "default_true")]
        guest: bool,
        #[serde(default = "default_true")]
        save: bool,
        #[serde(default = "default_true")]
        auto_mount: bool,
    },
    Unmount {
        target: String,
    },
    Forget {
        id: String,
    },
    SetAutoMount {
        id: String,
        auto_mount: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RpcResponse {
    Pong {
        version: String,
    },
    Hosts {
        hosts: Vec<DiscoveredHost>,
    },
    Shares {
        host: String,
        dialect: String,
        encrypted: bool,
        shares: Vec<ShareEntry>,
    },
    Mounts {
        mounts: Vec<MountStatus>,
    },
    Mounted {
        mount: MountStatus,
    },
    Ok {
        message: String,
    },
    Error {
        message: String,
    },
}

pub fn make_mount_id(host: &str, share: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect::<String>()
            .trim_matches('-')
            .to_string()
    };
    format!("smb-{}-{}", clean(host), clean(share))
}
