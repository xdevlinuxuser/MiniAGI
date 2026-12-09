---
name: desktop-control
description: See the screen and control the mouse or keyboard. Use when the user asks to take a screenshot, click, type, scroll, or automate a GUI app.
---

# Desktop control

## Tools

- `screenshot` captures the screen and attaches it to the conversation.
- `computer` moves the pointer, clicks, scrolls, types, and presses keys.

## Steps

1. Take a screenshot first. Never click blind.
2. Describe what you see and the exact target before acting.
3. Work in small steps: move, screenshot, click, screenshot, type, screenshot.
4. After typing, verify the text on screen before submitting it.
5. Stop and ask if a dialog looks destructive, financial, or security-related.

## Dependencies

- X11: `xdotool` for input; `scrot`, `gnome-screenshot`, `spectacle`, or ImageMagick `import` for screenshots.
- Wayland: `ydotool` for input; `grim` for screenshots on Hyprland or Sway.
- macOS: `screencapture` for screenshots. Use `osascript` for input if `computer` reports no backend.

## Safety

- Do not enter passwords, payment details, or API keys into a GUI unless the user explicitly asks.
- Avoid destructive clicks such as delete, format, or uninstall without confirmation.
- If the target is not visible, take a fresh screenshot instead of guessing coordinates.
