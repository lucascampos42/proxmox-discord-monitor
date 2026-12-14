use std::collections::HashMap;
use std::env;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Guest {
    kind: &'static str,
    name: String,
    status: String,
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn send_discord(token: &str, channel_id: &str, msg: &str) {
    let url = format!("https://discord.com/api/v10/channels/{channel_id}/messages");
    let body = format!("{{\"content\":{}}}", json_escape(msg));
    let res = Command::new("curl")
        .args([
            "-sS",
            "--max-time",
            "10",
            "-X",
            "POST",
            "-H",
            &format!("Authorization: Bot {token}"),
            "-H",
            "Content-Type: application/json",
            "-d",
            &body,
            &url,
        ])
        .output();

    if let Err(e) = res {
        eprintln!("Erro ao executar curl: {e}");
    }
}

fn parse_guests(cmd: &str, kind: &'static str, out: &mut HashMap<String, Guest>) {
    let Ok(output) = Command::new(cmd).arg("list").output() else {
        return;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.is_empty() {
            continue;
        }
        let vmid = cols[0].to_string();
        let (name, status) = if kind == "VM" && cols.len() >= 3 {
            (cols[1].to_string(), cols[2].to_string())
        } else if kind == "CT" && cols.len() >= 3 {
            (cols.last().unwrap_or(&"").to_string(), cols[1].to_string())
        } else {
            continue;
        };
        out.insert(format!("{kind}:{vmid}"), Guest { kind, name, status });
    }
}

fn get_all_guests() -> HashMap<String, Guest> {
    let mut map = HashMap::new();
    parse_guests("qm", "VM", &mut map);
    parse_guests("pct", "CT", &mut map);
    map
}

fn is_proc_running(names: &[&str]) -> bool {
    for name in names {
        if let Ok(out) = Command::new("pgrep").args(["-x", name]).output() {
            if out.status.success() {
                return true;
            }
        }
    }
    false
}

fn check_recent_logins() -> Vec<String> {
    let Ok(out) = Command::new("journalctl")
        .args([
            "-u",
            "ssh",
            "-u",
            "pvedaemon",
            "--since",
            "32 seconds ago",
            "--no-pager",
            "-q",
        ])
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .filter(|l| l.contains("Accepted ") || l.contains("successful auth for user"))
        .map(|l| l.trim().to_string())
        .collect()
}

fn check_updates() -> Vec<String> {
    let _ = Command::new("apt-get").args(["update", "-qq"]).output();
    let Ok(output) = Command::new("apt").args(["list", "--upgradable"]).output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| l.split('/').next().map(|s| s.to_string()))
        .collect()
}

fn main() {
    let token = env::var("DISCORD_TOKEN").expect("DISCORD_TOKEN não definido");
    let channel_id = env::var("DISCORD_CHANNEL_ID").expect("DISCORD_CHANNEL_ID não definido");

    let mut prev_guests = get_all_guests();
    let mut prev_backup = is_proc_running(&["vzdump"]);
    let mut prev_upgrade = is_proc_running(&["dpkg", "apt", "apt-get"]);
    let mut last_update_count: usize = 0;
    let mut last_update_check = Instant::now() - Duration::from_secs(6 * 3600);

    send_discord(
        &token,
        &channel_id,
        &format!(
            "🟢 **Proxmox Monitor iniciado** ({} VMs/CTs monitoradas)",
            prev_guests.len()
        ),
    );

    loop {
        thread::sleep(Duration::from_secs(30));

        // 1. VMs e CTs
        let curr_guests = get_all_guests();
        for (key, curr) in &curr_guests {
            if let Some(prev) = prev_guests.get(key) {
                if prev.status != curr.status {
                    let icon = if curr.status == "running" { "🟢" } else { "🔴" };
                    let id = key.split(':').nth(1).unwrap_or(key);
                    send_discord(
                        &token,
                        &channel_id,
                        &format!(
                            "{icon} **{} {id} ({})** mudou: `{}` → `{}`",
                            curr.kind, curr.name, prev.status, curr.status
                        ),
                    );
                }
            }
        }
        prev_guests = curr_guests;

        // 2. Novos logins (SSH / Web)
        for login in check_recent_logins() {
            send_discord(&token, &channel_id, &format!("🔐 **Novo login:**\n`{login}`"));
        }

        // 3. Backup (vzdump)
        let curr_backup = is_proc_running(&["vzdump"]);
        if curr_backup != prev_backup {
            let msg = if curr_backup {
                "💾 **Backup (`vzdump`) iniciado no Proxmox**"
            } else {
                "✅ **Backup (`vzdump`) finalizado no Proxmox**"
            };
            send_discord(&token, &channel_id, msg);
            prev_backup = curr_backup;
        }

        // 4. Atualizações em andamento (dpkg/apt)
        let curr_upgrade = is_proc_running(&["dpkg"]);
        if curr_upgrade != prev_upgrade {
            let msg = if curr_upgrade {
                "🔄 **Atualização de sistema iniciada no Proxmox**"
            } else {
                "✅ **Atualização de sistema finalizada no Proxmox**"
            };
            send_discord(&token, &channel_id, msg);
            prev_upgrade = curr_upgrade;
        }

        // 5. Atualizações pendentes (a cada 6h)
        if last_update_check.elapsed() >= Duration::from_secs(6 * 3600) {
            last_update_check = Instant::now();
            let updates = check_updates();
            if !updates.is_empty() && updates.len() != last_update_count {
                let preview: Vec<&str> = updates.iter().take(15).map(|s| s.as_str()).collect();
                let extra = if updates.len() > 15 {
                    format!(" ... (+{})", updates.len() - 15)
                } else {
                    String::new()
                };
                send_discord(
                    &token,
                    &channel_id,
                    &format!(
                        "📦 **{} atualizações disponíveis no Proxmox:**\n`{}{}`",
                        updates.len(),
                        preview.join(", "),
                        extra
                    ),
                );
            }
            last_update_count = updates.len();
        }
    }
}
