---
name: system-diagnostics
description: Check the health of a Linux or macOS machine. Use when the user says something is slow, broken, full, hot, or asks for a system check.
---

# System diagnostics

## Steps

1. Start read-only. Do not kill processes or delete files without asking.
2. Check the basics: `uname -a`, `uptime`, `free -h` on Linux or `vm_stat` on macOS, and `df -h`.
3. Find pressure with `ps aux --sort=-%cpu | head` and `ps aux --sort=-%mem | head`.
4. Check recent errors with `journalctl -p err -b --no-pager | tail -50` on systemd, or `dmesg | tail -50`.
5. Check failed services with `systemctl --failed`.
6. For network issues, use `ip addr`, `ip route`, and `curl -I https://example.com`.
7. Summarize the likely cause, the evidence, and one safe next step. Ask before making changes.

## Notes

- On aerynOS, `moss state list` shows system states. Only activate an older state with the user's approval.
- Prefer `journalctl --since "1 hour ago"` over dumping the whole log.
- Never paste secrets or full environment dumps into the conversation.
