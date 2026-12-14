use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

const COLOR_GREEN: u32 = 0x2ecc71;
const COLOR_RED: u32 = 0xe74c3c;
const COLOR_YELLOW: u32 = 0xf1c40f;
const COLOR_ORANGE: u32 = 0xe67e22;
const COLOR_BLUE: u32 = 0x3498db;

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

fn send_embed(token: &str, channel_id: &str, title: &str, desc: &str, color: u32) {
    let url = format!("https://discord.com/api/v10/channels/{channel_id}/messages");
    let body = format!(
        "{{\"embeds\":[{{\"title\":{},\"description\":{},\"color\":{color}}}]}}",
        json_escape(title),
        json_escape(desc)
    );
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

fn check_auth_events(since_secs: u64) -> (Vec<String>, Vec<String>) {
    let since_arg = format!("{since_secs} seconds ago");
    let Ok(out) = Command::new("journalctl")
        .args([
            "-u",
            "ssh",
            "-u",
            "pvedaemon",
            "--since",
            &since_arg,
            "--no-pager",
            "-q",
        ])
        .output()
    else {
        return (Vec::new(), Vec::new());
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut ok = Vec::new();
    let mut fail = Vec::new();
    for line in text.lines() {
        if line.contains("Accepted ") || line.contains("successful auth for user") {
            ok.push(line.trim().to_string());
        } else if line.contains("Failed password") || line.contains("authentication failure") {
            fail.push(line.trim().to_string());
        }
    }
    (ok, fail)
}

fn check_high_storages(threshold: f64) -> Vec<(String, f64)> {
    let Ok(out) = Command::new("pvesm").arg("status").output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut high = Vec::new();
    for line in text.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 7 && cols[2] == "active" {
            if let Ok(pct) = cols[6].trim_end_matches('%').parse::<f64>() {
                if pct >= threshold {
                    high.push((cols[0].to_string(), pct));
                }
            }
        }
    }
    high
}

fn check_ram_percent() -> Option<f64> {
    let text = fs::read_to_string("/proc/meminfo").ok()?;
    let mut total: f64 = 0.0;
    let mut avail: f64 = 0.0;
    for line in text.lines() {
        if line.starts_with("MemTotal:") {
            total = line.split_whitespace().nth(1)?.parse().ok()?;
        } else if line.starts_with("MemAvailable:") {
            avail = line.split_whitespace().nth(1)?.parse().ok()?;
        }
    }
    if total > 0.0 {
        Some(((total - avail) / total) * 100.0)
    } else {
        None
    }
}

fn check_max_cpu_temp() -> Option<f64> {
    let mut max_temp: Option<f64> = None;
    let Ok(entries) = fs::read_dir("/sys/class/hwmon") else {
        return None;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(files) = fs::read_dir(&path) else {
            continue;
        };
        for f in files.flatten() {
            let name = f.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with("temp") && name_str.ends_with("_input") {
                if let Ok(raw) = fs::read_to_string(f.path()) {
                    if let Ok(millideg) = raw.trim().parse::<f64>() {
                        let deg = millideg / 1000.0;
                        if deg > 0.0 && deg < 150.0 {
                            max_temp = Some(max_temp.map_or(deg, |m| m.max(deg)));
                        }
                    }
                }
            }
        }
    }
    max_temp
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
    let interval_secs: u64 = env::var("CHECK_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&v| v >= 2)
        .unwrap_or(10);

    let mut prev_guests = get_all_guests();
    let mut prev_backup = is_proc_running(&["vzdump"]);
    let mut prev_upgrade = is_proc_running(&["dpkg"]);
    let mut alerted_storages: HashSet<String> = HashSet::new();
    let mut ram_alerted = false;
    let mut temp_alerted = false;
    let mut last_update_count: usize = 0;
    let mut last_update_check = Instant::now() - Duration::from_secs(6 * 3600);

    send_embed(
        &token,
        &channel_id,
        "🟢 Proxmox Monitor iniciado",
        &format!(
            "Monitorando **{}** VMs/CTs a cada **{}s**.",
            prev_guests.len(),
            interval_secs
        ),
        COLOR_GREEN,
    );

    loop {
        thread::sleep(Duration::from_secs(interval_secs));

        // 1. VMs e CTs
        let curr_guests = get_all_guests();
        for (key, curr) in &curr_guests {
            if let Some(prev) = prev_guests.get(key) {
                if prev.status != curr.status {
                    let (title, color) = if curr.status == "running" {
                        (format!("🟢 {} {} ({}) ligada", curr.kind, key.split(':').nth(1).unwrap_or(key), curr.name), COLOR_GREEN)
                    } else {
                        (format!("🔴 {} {} ({}) desligada", curr.kind, key.split(':').nth(1).unwrap_or(key), curr.name), COLOR_RED)
                    };
                    send_embed(
                        &token,
                        &channel_id,
                        &title,
                        &format!("Status: `{}` → `{}`", prev.status, curr.status),
                        color,
                    );
                }
            }
        }
        prev_guests = curr_guests;

        // 2. Logins e falhas de login
        let (ok_logins, fail_logins) = check_auth_events(interval_secs + 2);
        for login in ok_logins {
            send_embed(&token, &channel_id, "🔐 Novo login", &format!("`{login}`"), COLOR_BLUE);
        }
        for fail in fail_logins {
            send_embed(&token, &channel_id, "🚨 Falha de login", &format!("`{fail}`"), COLOR_ORANGE);
        }

        // 3. Backup (vzdump)
        let curr_backup = is_proc_running(&["vzdump"]);
        if curr_backup != prev_backup {
            if curr_backup {
                send_embed(&token, &channel_id, "💾 Backup iniciado", "`vzdump` em execução no Proxmox.", COLOR_BLUE);
            } else {
                send_embed(&token, &channel_id, "✅ Backup finalizado", "`vzdump` concluído.", COLOR_GREEN);
            }
            prev_backup = curr_backup;
        }

        // 4. Atualizações em andamento (dpkg)
        let curr_upgrade = is_proc_running(&["dpkg"]);
        if curr_upgrade != prev_upgrade {
            if curr_upgrade {
                send_embed(&token, &channel_id, "🔄 Atualização iniciada", "`dpkg` instalando pacotes.", COLOR_YELLOW);
            } else {
                send_embed(&token, &channel_id, "✅ Atualização finalizada", "Pacotes atualizados.", COLOR_GREEN);
            }
            prev_upgrade = curr_upgrade;
        }

        // 5. Espaço em disco (>= 85%)
        let high_storages = check_high_storages(85.0);
        let high_names: HashSet<String> = high_storages.iter().map(|(n, _)| n.clone()).collect();
        for (name, pct) in &high_storages {
            if !alerted_storages.contains(name) {
                send_embed(
                    &token,
                    &channel_id,
                    "⚠️ Disco quase cheio",
                    &format!("Storage **{name}** está em **{pct:.1}%** de uso."),
                    COLOR_YELLOW,
                );
            }
        }
        alerted_storages = high_names;

        // 6. RAM (>= 90%)
        if let Some(ram_pct) = check_ram_percent() {
            if ram_pct >= 90.0 && !ram_alerted {
                send_embed(
                    &token,
                    &channel_id,
                    "⚠️ Uso alto de RAM",
                    &format!("Memória RAM em **{ram_pct:.1}%**."),
                    COLOR_YELLOW,
                );
                ram_alerted = true;
            } else if ram_pct < 85.0 {
                ram_alerted = false;
            }
        }

        // 7. Temperatura CPU (>= 80°C)
        if let Some(temp) = check_max_cpu_temp() {
            if temp >= 80.0 && !temp_alerted {
                send_embed(
                    &token,
                    &channel_id,
                    "🌡️ Temperatura alta na CPU",
                    &format!("Sensor atingiu **{temp:.1} °C**."),
                    COLOR_RED,
                );
                temp_alerted = true;
            } else if temp < 75.0 {
                temp_alerted = false;
            }
        }

        // 8. Atualizações pendentes (a cada 6h)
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
                send_embed(
                    &token,
                    &channel_id,
                    &format!("📦 {} atualizações disponíveis", updates.len()),
                    &format!("`{}{}`", preview.join(", "), extra),
                    COLOR_YELLOW,
                );
            }
            last_update_count = updates.len();
        }
    }
}
