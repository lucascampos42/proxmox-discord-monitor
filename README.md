# Proxmox Discord Monitor

Monitor leve em Rust (binário estático, sem dependências externas) para enviar alertas do **Proxmox VE** para um canal do **Discord**.

## Funcionalidades
- **VMs e Containers (`qm` / `pct`):** notifica mudanças de estado (`running` ↔ `stopped`) a cada 30s.
- **Logins:** alerta novos logins via SSH e interface web (`pvedaemon`).
- **Backups (`vzdump`):** notifica início e fim de jobs de backup.
- **Atualizações:** avisa quando uma atualização (`dpkg`) inicia/termina e verifica pacotes `apt` pendentes a cada 6 horas.

## Compilação (binário estático)

```bash
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl
```

O binário será gerado em:
`target/x86_64-unknown-linux-musl/release/proxmox-discord-monitor`

## Instalação no Proxmox VE

1. Copie o binário para o servidor:
   ```bash
   scp target/x86_64-unknown-linux-musl/release/proxmox-discord-monitor root@<IP_DO_PROXMOX>:/usr/local/bin/
   ```

2. Crie o arquivo de configuração `/etc/default/proxmox-discord-monitor` no Proxmox:
   ```env
   DISCORD_TOKEN=seu_bot_token_aqui
   DISCORD_CHANNEL_ID=id_do_canal_aqui
   ```
   ```bash
   chmod 600 /etc/default/proxmox-discord-monitor
   ```

3. Crie o serviço `/etc/systemd/system/proxmox-discord-monitor.service`:
   ```ini
   [Unit]
   Description=Proxmox Discord Monitor
   After=network-online.target pvedaemon.service
   Wants=network-online.target

   [Service]
   Type=simple
   EnvironmentFile=/etc/default/proxmox-discord-monitor
   ExecStart=/usr/local/bin/proxmox-discord-monitor
   Restart=always
   RestartSec=10

   [Install]
   WantedBy=multi-user.target
   ```

4. Ative e inicie o serviço:
   ```bash
   systemctl daemon-reload
   systemctl enable --now proxmox-discord-monitor
   ```
