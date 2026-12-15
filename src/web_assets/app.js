/* MiniAGI Web — browser client.
   No dependencies: SSE over fetch, a small Markdown renderer, and the
   terminal-independent rendering of agent events. */

const state = {
  token: "",
  busy: false,
  streaming: false,
  cancelled: false,
  pendingPermissionId: null,
  turn: null,
  thinking: null,
  toolCards: [],
  hadAssistant: false,
  currentSessionId: null,
};

const el = {};

document.addEventListener("DOMContentLoaded", init);

async function init() {
  cacheDom();
  bindEvents();
  state.token = readToken();
  resizeInput();
  try {
    await loadStatus();
  } catch (error) {
    if (!state.token) {
      showUnlock("Access token required.");
    } else {
      showToast(error.message);
    }
  }
}

function cacheDom() {
  el.sidebar = document.getElementById("sidebar");
  el.sidebarClose = document.getElementById("sidebarClose");
  el.sidebarScrim = document.getElementById("sidebarScrim");
  el.menuButton = document.getElementById("menuButton");
  el.newChat = document.getElementById("newChat");
  el.sessionList = document.getElementById("sessionList");
  el.providerName = document.getElementById("providerName");
  el.modelName = document.getElementById("modelName");
  el.modeName = document.getElementById("modeName");
  el.tokenTotal = document.getElementById("tokenTotal");
  el.version = document.getElementById("version");
  el.sessionTitle = document.getElementById("sessionTitle");
  el.sessionMeta = document.getElementById("sessionMeta");
  el.statusDot = document.getElementById("statusDot");
  el.statusText = document.getElementById("statusText");
  el.modePill = document.getElementById("modePill");
  el.stopButton = document.getElementById("stopButton");
  el.messages = document.getElementById("messages");
  el.welcome = document.getElementById("welcome");
  el.composer = document.getElementById("composer");
  el.input = document.getElementById("input");
  el.sendButton = document.getElementById("sendButton");
  el.tokenHint = document.getElementById("tokenHint");
  el.permissionModal = document.getElementById("permissionModal");
  el.permissionKicker = document.getElementById("permissionKicker");
  el.permissionTitle = document.getElementById("permissionTitle");
  el.permissionSub = document.getElementById("permissionSub");
  el.permissionDescription = document.getElementById("permissionDescription");
  el.allowPermission = document.getElementById("allowPermission");
  el.alwaysPermission = document.getElementById("alwaysPermission");
  el.denyPermission = document.getElementById("denyPermission");
  el.unlock = document.getElementById("unlock");
  el.unlockForm = document.getElementById("unlockForm");
  el.tokenInput = document.getElementById("tokenInput");
  el.unlockError = document.getElementById("unlockError");
  el.toast = document.getElementById("toast");
}

function bindEvents() {
  el.composer.addEventListener("submit", (event) => {
    event.preventDefault();
    const text = el.input.value.trim();
    if (!text || state.busy) return;
    el.input.value = "";
    resizeInput();
    sendMessage(text);
  });

  el.input.addEventListener("input", resizeInput);
  el.input.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      el.composer.requestSubmit();
    }
  });

  document.querySelectorAll(".suggestions button").forEach((button) => {
    button.addEventListener("click", () => {
      if (state.busy) return;
      el.input.value = button.dataset.prompt || "";
      resizeInput();
      el.composer.requestSubmit();
    });
  });

  el.newChat.addEventListener("click", newChat);
  el.stopButton.addEventListener("click", stopRun);
  el.menuButton.addEventListener("click", openSidebar);
  el.sidebarClose.addEventListener("click", closeSidebar);
  el.sidebarScrim.addEventListener("click", closeSidebar);
  el.allowPermission.addEventListener("click", () => respondPermission("allow"));
  el.alwaysPermission.addEventListener("click", () => respondPermission("always"));
  el.denyPermission.addEventListener("click", () => respondPermission("deny"));

  el.unlockForm.addEventListener("submit", async (event) => {
    event.preventDefault();
    const token = el.tokenInput.value.trim();
    if (!token) return;
    state.token = token;
    localStorage.setItem("miniagi_web_token", token);
    try {
      await loadStatus();
      hideUnlock();
      showToast("Connected to MiniAGI Web.");
    } catch (error) {
      showUnlock(error.message);
    }
  });

  window.addEventListener("keydown", (event) => {
    if (event.key === "Escape") closeSidebar();
  });
}

function readToken() {
  const params = new URLSearchParams(window.location.search);
  const fromUrl = params.get("token");
  if (fromUrl) {
    localStorage.setItem("miniagi_web_token", fromUrl);
    params.delete("token");
    const query = params.toString();
    window.history.replaceState(
      null,
      "",
      window.location.pathname + (query ? `?${query}` : "") + window.location.hash
    );
    return fromUrl;
  }
  return localStorage.getItem("miniagi_web_token") || "";
}

async function api(path, options = {}) {
  const headers = new Headers(options.headers || {});
  if (state.token) headers.set("X-MiniAGI-Token", state.token);
  if (options.body && !headers.has("Content-Type")) {
    headers.set("Content-Type", "application/json");
  }
  const response = await fetch(path, {
    ...options,
    headers,
    credentials: "same-origin",
  });
  if (response.status === 401) {
    showUnlock("That access token was not accepted.");
    throw new Error("unauthorized");
  }
  if (!response.ok) {
    let message = `Request failed (${response.status}).`;
    try {
      const data = await response.json();
      if (data && data.error) message = data.error;
    } catch {
      /* keep the generic message */
    }
    throw new Error(message);
  }
  return response;
}

async function loadStatus() {
  const response = await api("/api/status");
  const data = await response.json();
  applyStatus(data);
  hideUnlock();
  renderMessages(data.messages || []);
  await loadSessions();
  if (data.busy && !state.streaming) {
    setBusy(true, "Working in another tab…");
    window.setTimeout(pollBusy, 2000);
  } else if (!state.streaming) {
    setBusy(false, "Ready");
  }
}

async function pollBusy() {
  if (!state.busy || state.streaming) return;
  try {
    const data = await (await api("/api/status")).json();
    applyStatus(data);
    if (data.busy) {
      window.setTimeout(pollBusy, 2000);
    } else {
      setBusy(false, "Ready");
      await loadSessions();
      renderMessages(data.messages || []);
    }
  } catch {
    window.setTimeout(pollBusy, 4000);
  }
}

function applyStatus(data) {
  state.currentSessionId = data.session ? data.session.id : null;
  el.providerName.textContent = data.provider || "—";
  el.modelName.textContent = data.model || "—";
  el.modeName.textContent = data.mode || "—";
  el.modePill.textContent = data.mode || "full";
  el.sessionTitle.textContent =
    (data.session && data.session.title) || "New conversation";
  const count = (data.session && data.session.messages) || 0;
  el.sessionMeta.textContent = `${count} message${count === 1 ? "" : "s"} · ${data.home || ""}`;
  const tokens = data.session && data.session.usage ? data.session.usage.total_tokens || 0 : 0;
  el.tokenTotal.textContent = formatTokens(tokens);
  el.tokenHint.textContent = `${formatTokens(tokens)} tokens`;
  el.version.textContent = `MiniAGI Web ${data.version || ""}`;
  document.title = `${(data.session && data.session.title) || "MiniAGI Web"} · MiniAGI Web`;
}

async function loadSessions() {
  const data = await (await api("/api/sessions")).json();
  const sessions = Array.isArray(data.sessions) ? data.sessions : [];
  el.sessionList.innerHTML = "";
  if (!sessions.length) {
    const empty = document.createElement("p");
    empty.className = "muted";
    empty.textContent = "No saved sessions yet.";
    el.sessionList.append(empty);
    return;
  }
  for (const session of sessions) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "session-item";
    if (session.id === state.currentSessionId) button.classList.add("active");
    const title = document.createElement("strong");
    title.textContent = session.title || "Untitled";
    const meta = document.createElement("span");
    meta.textContent = `${formatDate(session.updated)} · ${session.provider || "agent"}`;
    button.append(title, meta);
    button.addEventListener("click", () => resumeSession(session.id));
    el.sessionList.append(button);
  }
}

async function newChat() {
  if (state.busy) {
    showToast("Wait for the current answer to finish, or press Stop.");
    return;
  }
  try {
    const data = await (await api("/api/new", { method: "POST", body: "{}" })).json();
    applyStatus(data);
    renderMessages([]);
    setBusy(false, "Ready");
    await loadSessions();
    closeSidebar();
    el.input.focus();
  } catch (error) {
    showToast(error.message);
  }
}

async function resumeSession(id) {
  if (state.busy) {
    showToast("Wait for the current answer to finish, or press Stop.");
    return;
  }
  try {
    const data = await (
      await api("/api/resume", { method: "POST", body: JSON.stringify({ id }) })
    ).json();
    applyStatus(data);
    renderMessages(data.messages || []);
    setBusy(false, "Ready");
    await loadSessions();
    closeSidebar();
  } catch (error) {
    showToast(error.message);
  }
}

async function sendMessage(text) {
  if (state.busy) return;
  hideWelcome();
  state.turn = createTurn();
  state.toolCards = [];
  state.hadAssistant = false;
  state.cancelled = false;
  state.streaming = true;

  state.turn.append(userRow(text));
  setBusy(true, "Thinking…");
  showThinking("Thinking…");
  scrollBottom(true);

  try {
    const response = await api("/api/chat", {
      method: "POST",
      headers: { "Accept": "text/event-stream" },
      body: JSON.stringify({ message: text }),
    });
    if (!response.body) throw new Error("This browser cannot stream responses.");
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let buffer = "";
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });
      let boundary;
      while ((boundary = buffer.indexOf("\n\n")) >= 0) {
        const chunk = buffer.slice(0, boundary);
        buffer = buffer.slice(boundary + 2);
        handleSseChunk(chunk);
      }
    }
    buffer += decoder.decode();
    if (buffer.trim()) handleSseChunk(buffer);
  } catch (error) {
    if (error.message !== "unauthorized") {
      appendSystem("error", error.message);
    }
  } finally {
    state.streaming = false;
    hideThinking();
    setBusy(false, "Ready");
    state.turn = null;
    state.pendingPermissionId = null;
    el.permissionModal.hidden = true;
    loadSessions().catch(() => {});
  }
}

function handleSseChunk(chunk) {
  let event = "message";
  let data = "";
  for (const line of chunk.split("\n")) {
    if (line.startsWith("event:")) event = line.slice(6).trim();
    else if (line.startsWith("data:")) data += line.slice(5).trimStart();
  }
  if (!data) return;
  let payload;
  try {
    payload = JSON.parse(data);
  } catch {
    return;
  }
  handleEvent(event, payload);
}

function handleEvent(event, payload) {
  switch (event) {
    case "assistant":
      hideThinking();
      appendAssistant(payload.text || "");
      break;
    case "tool_start":
      appendToolCard(payload.name || "tool", payload.args || "");
      showThinking(`Running ${payload.name || "tool"}…`);
      break;
    case "tool_end":
      finishToolCard(payload.name || "tool", !!payload.ok, payload.output || "");
      showThinking("Working…");
      break;
    case "usage":
      updateTokenUsage(payload);
      break;
    case "step":
      setStatus(`Step ${payload.step}…`);
      break;
    case "warning":
      appendSystem("warning", payload.text || "");
      break;
    case "reflection":
      appendSystem("learn", payload.text || "");
      break;
    case "permission":
      showPermission(payload);
      break;
    case "done":
      handleDone(payload);
      break;
    case "error":
      if (payload.cancelled) {
        state.cancelled = true;
        appendSystem("", "Stopped.");
      } else {
        appendSystem("error", payload.message || "The request failed.");
      }
      break;
    default:
      break;
  }
}

function handleDone(payload) {
  hideThinking();
  if (!state.hadAssistant && payload.text) appendAssistant(payload.text);
  if (payload.cancelled && !state.cancelled) appendSystem("", "Stopped.");
  if (payload.history_error) {
    appendSystem("warning", `Could not write the transcript: ${payload.history_error}`);
  }
  if (payload.session) {
    state.currentSessionId = payload.session.id;
    el.sessionTitle.textContent = payload.session.title || "Conversation";
    const count = payload.session.messages || 0;
    el.sessionMeta.textContent = `${count} message${count === 1 ? "" : "s"} · ${payload.session.provider || ""}`;
    document.title = `${payload.session.title || "MiniAGI Web"} · MiniAGI Web`;
  }
  if (payload.usage) updateTokenUsage(payload.usage);
  loadSessions().catch(() => {});
}

function updateTokenUsage(usage) {
  const total = usage.total_tokens || 0;
  el.tokenTotal.textContent = formatTokens(total);
  el.tokenHint.textContent = `${formatTokens(total)} tokens`;
}

function showPermission(payload) {
  state.pendingPermissionId = payload.id;
  el.permissionKicker.textContent = payload.dangerous
    ? "Dangerous tool request"
    : "Permission required";
  el.permissionTitle.textContent = `Allow ${payload.tool || "this tool"}?`;
  el.permissionSub.textContent = payload.dangerous
    ? "This command matches a dangerous pattern. Review it carefully."
    : "MiniAGI wants to run a tool on this machine.";
  el.permissionDescription.textContent = payload.description || "";
  el.permissionModal.hidden = false;
  setStatus("Waiting for permission…");
}

async function respondPermission(decision) {
  const id = state.pendingPermissionId;
  if (!id) return;
  state.pendingPermissionId = null;
  el.permissionModal.hidden = true;
  setStatus("Working…");
  try {
    await api("/api/permission", {
      method: "POST",
      body: JSON.stringify({ id, decision }),
    });
  } catch (error) {
    showToast(error.message);
  }
}

async function stopRun() {
  if (!state.busy) return;
  el.stopButton.disabled = true;
  el.permissionModal.hidden = true;
  state.pendingPermissionId = null;
  setStatus("Stopping…");
  try {
    await api("/api/cancel", { method: "POST", body: "{}" });
  } catch (error) {
    showToast(error.message);
  }
}

function setBusy(busy, label) {
  state.busy = busy;
  el.sendButton.disabled = busy;
  el.stopButton.hidden = !busy;
  el.stopButton.disabled = !busy;
  el.statusDot.classList.toggle("busy", busy);
  el.statusText.textContent = label || (busy ? "Working…" : "Ready");
}

function setStatus(text) {
  el.statusText.textContent = text;
}

function createTurn() {
  const turn = document.createElement("div");
  turn.className = "turn";
  el.messages.append(turn);
  return turn;
}

function userRow(text) {
  const row = document.createElement("div");
  row.className = "message user";
  const avatar = document.createElement("div");
  avatar.className = "avatar";
  avatar.textContent = "you";
  const bubble = document.createElement("div");
  bubble.className = "bubble";
  bubble.textContent = text;
  row.append(avatar, bubble);
  return row;
}

function assistantRow(text) {
  const row = document.createElement("div");
  row.className = "message assistant";
  const avatar = document.createElement("div");
  avatar.className = "avatar";
  avatar.textContent = "M";
  const bubble = document.createElement("div");
  bubble.className = "bubble";
  bubble.innerHTML = renderMarkdown(text);
  row.append(avatar, bubble);
  return row;
}

function appendAssistant(text) {
  if (!text || !text.trim()) return;
  hideThinking();
  const turn = state.turn || createTurn();
  turn.append(assistantRow(text));
  state.hadAssistant = true;
  scrollBottom();
}

function appendSystem(kind, text) {
  if (!text) return;
  const row = document.createElement("div");
  row.className = "system-row";
  if (kind) row.classList.add(kind);
  row.textContent = text;
  (state.turn || el.messages).append(row);
  scrollBottom();
}

function showThinking(label) {
  hideThinking();
  const row = document.createElement("div");
  row.className = "thinking";
  const spinner = document.createElement("span");
  spinner.className = "spinner";
  const text = document.createElement("span");
  text.textContent = label || "Working…";
  row.append(spinner, text);
  (state.turn || el.messages).append(row);
  state.thinking = row;
  scrollBottom();
}

function hideThinking() {
  if (state.thinking) {
    state.thinking.remove();
    state.thinking = null;
  }
}

function appendToolCard(name, args) {
  hideThinking();
  const record = toolCard(name, args, state.turn || el.messages);
  state.toolCards.push(record);
  scrollBottom();
  return record;
}

function toolCard(name, args, parent) {
  const card = document.createElement("div");
  card.className = "tool-card pending";

  const head = document.createElement("button");
  head.type = "button";
  head.className = "tool-head";
  head.setAttribute("aria-expanded", "true");

  const icon = document.createElement("span");
  icon.className = "tool-icon";
  icon.textContent = "›";
  const toolName = document.createElement("span");
  toolName.className = "tool-name";
  toolName.textContent = name || "tool";
  const stateLabel = document.createElement("span");
  stateLabel.className = "tool-state";
  stateLabel.textContent = "running…";
  head.append(icon, toolName, stateLabel);

  const body = document.createElement("div");
  body.className = "tool-body";
  const argsLabel = document.createElement("div");
  argsLabel.className = "tool-label";
  argsLabel.textContent = "Arguments";
  const argsPre = document.createElement("pre");
  argsPre.textContent = args || "(none)";
  const outputLabel = document.createElement("div");
  outputLabel.className = "tool-label";
  outputLabel.textContent = "Output";
  outputLabel.hidden = true;
  const outputPre = document.createElement("pre");
  outputPre.hidden = true;
  body.append(argsLabel, argsPre, outputLabel, outputPre);

  head.addEventListener("click", () => {
    const isHidden = body.hidden;
    body.hidden = !isHidden;
    head.setAttribute("aria-expanded", String(isHidden));
  });

  card.append(head, body);
  parent.append(card);

  return {
    name: name || "tool",
    card,
    icon,
    stateLabel,
    outputLabel,
    outputPre,
    done: false,
  };
}

function finishToolCard(name, ok, output) {
  const record = [...state.toolCards]
    .reverse()
    .find((item) => item.name === name && !item.done);
  if (!record) return;
  finishToolRecord(record, ok, output);
  scrollBottom();
}

function finishToolRecord(record, ok, output) {
  record.done = true;
  record.card.classList.remove("pending");
  record.card.classList.add(ok ? "done" : "failed");
  record.icon.textContent = ok ? "✓" : "✗";
  record.stateLabel.textContent = ok ? "done" : "failed";
  record.outputLabel.hidden = false;
  record.outputPre.hidden = false;
  record.outputPre.textContent = output || "(no output)";
}

function renderMessages(messages) {
  el.messages.querySelectorAll(".turn, .message, .tool-card, .system-row, .thinking").forEach((node) => node.remove());
  hideThinking();
  const items = Array.isArray(messages) ? messages : [];
  if (!items.length) {
    el.welcome.hidden = false;
    return;
  }
  el.welcome.hidden = true;
  const records = [];
  for (const item of items) {
    if (!item || !item.role) continue;
    if (item.role === "user") {
      el.messages.append(userRow(item.content || ""));
    } else if (item.role === "assistant") {
      el.messages.append(assistantRow(item.content || ""));
    } else if (item.role === "tool_call") {
      records.push(toolCard(item.name || "tool", item.args || "", el.messages));
    } else if (item.role === "tool") {
      const record = [...records]
        .reverse()
        .find((candidate) => candidate.name === item.name && !candidate.done);
      if (record) finishToolRecord(record, item.ok !== false, item.content || "");
    }
  }
  for (const record of records) {
    if (!record.done) {
      record.done = true;
      record.card.classList.remove("pending");
      record.stateLabel.textContent = "completed";
      record.icon.textContent = "✓";
    }
  }
  scrollBottom(true);
}

function hideWelcome() {
  el.welcome.hidden = true;
}

function showWelcome() {
  el.welcome.hidden = false;
  el.messages.querySelectorAll(".turn, .message, .tool-card, .system-row, .thinking").forEach((node) => node.remove());
}

function resizeInput() {
  el.input.style.height = "auto";
  el.input.style.height = `${Math.min(el.input.scrollHeight, 190)}px`;
}

function scrollBottom(force = false) {
  if (force || isNearBottom()) {
    window.requestAnimationFrame(() => {
      el.messages.scrollTop = el.messages.scrollHeight;
    });
  }
}

function isNearBottom() {
  return (
    el.messages.scrollHeight - el.messages.scrollTop - el.messages.clientHeight < 160
  );
}

function openSidebar() {
  el.sidebar.classList.add("open");
  el.sidebarScrim.hidden = false;
}

function closeSidebar() {
  el.sidebar.classList.remove("open");
  el.sidebarScrim.hidden = true;
}

function showUnlock(message) {
  el.unlock.hidden = false;
  if (message) {
    el.unlockError.textContent = message;
    el.unlockError.hidden = false;
  }
  window.setTimeout(() => el.tokenInput.focus(), 60);
}

function hideUnlock() {
  el.unlock.hidden = true;
  el.unlockError.hidden = true;
}

let toastTimer = null;
function showToast(message) {
  el.toast.textContent = message;
  el.toast.hidden = false;
  window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => {
    el.toast.hidden = true;
  }, 3600);
}

function formatTokens(value) {
  const tokens = Number(value) || 0;
  if (tokens >= 1000000) return `${(tokens / 1000000).toFixed(1)}M`;
  if (tokens >= 1000) return `${(tokens / 1000).toFixed(1)}k`;
  return String(tokens);
}

function formatDate(value) {
  if (!value) return "";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

/* ---------- small, safe Markdown renderer ---------- */

function escapeHtml(text) {
  return String(text)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function renderMarkdown(source) {
  const fences = [];
  let text = String(source || "");
  text = text.replace(/```([\w.+-]*)\n([\s\S]*?)```/g, (_, language, code) => {
    const index = fences.length;
    fences.push({ language, code });
    return `\u0000FENCE${index}\u0000`;
  });
  text = escapeHtml(text);

  const inline = (value) =>
    value
      .replace(/`([^`]+)`/g, (_, code) => `<code>${code}</code>`)
      .replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>")
      .replace(/(^|[^*])\*([^*\n]+)\*/g, "$1<em>$2</em>")
      .replace(/~~([^~]+)~~/g, "<del>$1</del>")
      .replace(
        /\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g,
        '<a href="$2" target="_blank" rel="noopener noreferrer">$1</a>'
      )
      .replace(/(?<!href=")(?<!">)(https?:\/\/[^\s<"]+)/g, (url) => {
        const match = url.match(/^(.*?)([.,;:!?)]*)$/);
        const clean = match[1];
        const trailing = match[2] || "";
        return `<a href="${clean}" target="_blank" rel="noopener noreferrer">${clean}</a>${trailing}`;
      });

  const lines = text.split("\n");
  const out = [];
  let index = 0;
  while (index < lines.length) {
    const line = lines[index];
    const fence = line.match(/^\u0000FENCE(\d+)\u0000$/);
    if (fence) {
      const block = fences[Number(fence[1])];
      if (block) {
        const language = escapeHtml(block.language || "");
        const code = escapeHtml(block.code.replace(/\n$/, ""));
        out.push(
          `<pre><code${language ? ` class="language-${language}"` : ""}>${code}</code></pre>`
        );
      }
      index += 1;
      continue;
    }
    if (!line.trim()) {
      index += 1;
      continue;
    }
    if (/^\s*(-{3,}|\*{3,}|_{3,})\s*$/.test(line)) {
      out.push("<hr>");
      index += 1;
      continue;
    }
    const heading = line.match(/^(#{1,6})\s+(.*)$/);
    if (heading) {
      const level = heading[1].length;
      out.push(`<h${level}>${inline(heading[2])}</h${level}>`);
      index += 1;
      continue;
    }
    if (
      line.includes("|") &&
      index + 1 < lines.length &&
      /^\s*\|?[\s:|-]+\|?\s*$/.test(lines[index + 1]) &&
      lines[index + 1].includes("-")
    ) {
      const splitRow = (row) =>
        row
          .trim()
          .replace(/^\|/, "")
          .replace(/\|$/, "")
          .split("|")
          .map((cell) => cell.trim());
      const header = splitRow(line);
      const aligns = splitRow(lines[index + 1]).map((cell) => {
        if (cell.startsWith(":") && cell.endsWith(":")) return "center";
        if (cell.endsWith(":")) return "right";
        return "left";
      });
      index += 2;
      const rows = [];
      while (index < lines.length && lines[index].trim() && lines[index].includes("|")) {
        rows.push(splitRow(lines[index]));
        index += 1;
      }
      const headCells = header
        .map(
          (cell, cellIndex) =>
            `<th style="text-align:${aligns[cellIndex] || "left"}">${inline(cell)}</th>`
        )
        .join("");
      const bodyRows = rows
        .map(
          (row) =>
            `<tr>${row
              .map(
                (cell, cellIndex) =>
                  `<td style="text-align:${aligns[cellIndex] || "left"}">${inline(cell)}</td>`
              )
              .join("")}</tr>`
        )
        .join("");
      out.push(
        `<table><thead><tr>${headCells}</tr></thead>${bodyRows ? `<tbody>${bodyRows}</tbody>` : ""}</table>`
      );
      continue;
    }
    if (/^>\s?/.test(line)) {
      const parts = [];
      while (index < lines.length && /^>\s?/.test(lines[index])) {
        parts.push(lines[index].replace(/^>\s?/, ""));
        index += 1;
      }
      out.push(`<blockquote>${inline(parts.join("<br>"))}</blockquote>`);
      continue;
    }
    if (/^\s*[-*+]\s+/.test(line)) {
      const items = [];
      while (index < lines.length && /^\s*[-*+]\s+/.test(lines[index])) {
        const raw = lines[index].replace(/^\s*[-*+]\s+/, "");
        const task = raw.match(/^\[( |x|X)\]\s+(.*)$/);
        if (task) {
          const checked = task[1].toLowerCase() === "x" ? " checked" : "";
          items.push(
            `<li class="task"><input type="checkbox" disabled${checked}> ${inline(task[2])}</li>`
          );
        } else {
          items.push(`<li>${inline(raw)}</li>`);
        }
        index += 1;
      }
      out.push(`<ul>${items.join("")}</ul>`);
      continue;
    }
    if (/^\s*\d+[.)]\s+/.test(line)) {
      const items = [];
      while (index < lines.length && /^\s*\d+[.)]\s+/.test(lines[index])) {
        items.push(`<li>${inline(lines[index].replace(/^\s*\d+[.)]\s+/, ""))}</li>`);
        index += 1;
      }
      out.push(`<ol>${items.join("")}</ol>`);
      continue;
    }
    const paragraph = [];
    while (
      index < lines.length &&
      lines[index].trim() &&
      !/^\s*(-{3,}|\*{3,}|_{3,})\s*$/.test(lines[index]) &&
      !/^\s*[-*+]\s+/.test(lines[index]) &&
      !/^\s*\d+[.)]\s+/.test(lines[index]) &&
      !/^(#{1,6})\s+/.test(lines[index]) &&
      !/^>\s?/.test(lines[index]) &&
      !/^\u0000FENCE\d+\u0000$/.test(lines[index])
    ) {
      paragraph.push(lines[index]);
      index += 1;
    }
    out.push(`<p>${inline(paragraph.join("<br>"))}</p>`);
  }
  return out.join("");
}
