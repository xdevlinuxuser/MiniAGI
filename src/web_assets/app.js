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
  sessionsCache: [],
  sessionFilter: "",
  busyTimer: null,
  busyStart: 0,
  statusLabel: "Ready",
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
  el.sessionSearch = document.getElementById("sessionSearch");
  el.jumpBottom = document.getElementById("jumpBottom");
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

  el.sessionSearch.addEventListener("input", () => {
    state.sessionFilter = el.sessionSearch.value;
    renderSessions();
  });

  el.messages.addEventListener("scroll", updateJump, { passive: true });
  el.jumpBottom.addEventListener("click", () => scrollBottom(true));

  window.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      closeSidebar();
      return;
    }
    const mod = event.metaKey || event.ctrlKey;
    if (mod && event.key.toLowerCase() === "n") {
      event.preventDefault();
      newChat();
      return;
    }
    const tag = (document.activeElement && document.activeElement.tagName) || "";
    if (event.key === "/" && tag !== "INPUT" && tag !== "TEXTAREA") {
      event.preventDefault();
      el.input.focus();
    }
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
  state.sessionsCache = Array.isArray(data.sessions) ? data.sessions : [];
  renderSessions();
}

function renderSessions() {
  const filter = (state.sessionFilter || "").trim().toLowerCase();
  const sessions = state.sessionsCache.filter(
    (session) =>
      !filter ||
      `${session.title || ""} ${session.provider || ""} ${session.id || ""}`
        .toLowerCase()
        .includes(filter)
  );
  el.sessionList.innerHTML = "";
  if (!state.sessionsCache.length) {
    const empty = document.createElement("p");
    empty.className = "muted";
    empty.textContent = "No saved sessions yet.";
    el.sessionList.append(empty);
    return;
  }
  if (!sessions.length) {
    const empty = document.createElement("p");
    empty.className = "muted";
    empty.textContent = "No sessions match the filter.";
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
  state.statusLabel = label || (busy ? "Working…" : "Ready");
  el.sendButton.disabled = busy;
  el.stopButton.hidden = !busy;
  el.stopButton.disabled = !busy;
  el.statusDot.classList.toggle("busy", busy);
  if (busy) startBusyTimer();
  else stopBusyTimer();
  el.statusText.textContent = state.statusLabel;
}

function setStatus(text) {
  state.statusLabel = text;
  el.statusText.textContent =
    state.busy && !state.pendingPermissionId ? busyLabel(text) : text;
}

function busyLabel(text) {
  const seconds = state.busyStart
    ? Math.floor((Date.now() - state.busyStart) / 1000)
    : 0;
  return seconds > 0 ? `${text} · ${seconds}s` : text;
}

function startBusyTimer() {
  stopBusyTimer();
  state.busyStart = Date.now();
  state.busyTimer = setInterval(() => {
    if (!state.busy || state.pendingPermissionId) return;
    el.statusText.textContent = busyLabel(state.statusLabel);
  }, 1000);
}

function stopBusyTimer() {
  if (state.busyTimer) {
    clearInterval(state.busyTimer);
    state.busyTimer = null;
  }
  state.busyStart = 0;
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

function assistantRow(text, ts) {
  const row = document.createElement("div");
  row.className = "message assistant";
  const avatar = document.createElement("div");
  avatar.className = "avatar";
  avatar.textContent = "M";
  const body = document.createElement("div");
  body.className = "msg-body";
  const bubble = document.createElement("div");
  bubble.className = "bubble";
  bubble.innerHTML = renderMarkdown(text);

  const actions = document.createElement("div");
  actions.className = "msg-actions";
  const time = document.createElement("span");
  time.className = "msg-time";
  time.textContent = formatTime(ts);
  const copyButton = document.createElement("button");
  copyButton.type = "button";
  copyButton.className = "msg-copy";
  copyButton.textContent = "Copy";
  copyButton.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(text);
      copyButton.textContent = "Copied";
    } catch {
      copyButton.textContent = "Failed";
    }
    setTimeout(() => {
      copyButton.textContent = "Copy";
    }, 1600);
  });
  actions.append(time, copyButton);
  body.append(bubble, actions);
  row.append(avatar, body);

  bubble.querySelectorAll("pre").forEach((pre) => {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "copy-code";
    button.textContent = "Copy";
    button.addEventListener("click", async () => {
      const code = pre.querySelector("code");
      try {
        await navigator.clipboard.writeText(
          code ? code.textContent : pre.textContent || ""
        );
        button.textContent = "Copied";
      } catch {
        button.textContent = "Failed";
      }
      setTimeout(() => {
        button.textContent = "Copy";
      }, 1600);
    });
    pre.append(button);
  });

  return row;
}

function formatTime(ts) {
  const date = ts ? new Date(ts) : new Date();
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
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
      el.messages.append(assistantRow(item.content || "", item.ts));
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
      updateJump();
    });
  }
}

function isNearBottom() {
  return (
    el.messages.scrollHeight - el.messages.scrollTop - el.messages.clientHeight < 160
  );
}

function updateJump() {
  if (!el.jumpBottom) return;
  const hasContent = Boolean(el.messages.querySelector(".turn, .message"));
  el.jumpBottom.hidden = isNearBottom() || !hasContent;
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
        /!\[([^\]]*)\]\(((?:https?:\/\/|data:|\/)[^\s)]+)\)/g,
        '<img src="$2" alt="$1" loading="lazy">'
      )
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
        const chart = renderChartBlock(block);
        if (chart) {
          out.push(chart);
        } else {
          const language = escapeHtml(block.language || "");
          const code = block.code.replace(/\n$/, "");
          const highlighted = highlightCode(code, block.language || "");
          out.push(
            `<pre><code${language ? ` class="language-${language}"` : ""}>${highlighted}</code></pre>`
          );
        }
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

/* ---------- charts (SVG, no dependencies) ---------- */

const CHART_COLORS = [
  "#818cf8",
  "#a78bfa",
  "#22d3ee",
  "#34d399",
  "#fbbf24",
  "#f87171",
  "#38bdf8",
  "#f472b6",
];

function stripQuotes(value) {
  const trimmed = String(value || "").trim();
  if (
    trimmed.length >= 2 &&
    ((trimmed.startsWith('"') && trimmed.endsWith('"')) ||
      (trimmed.startsWith("'") && trimmed.endsWith("'")))
  ) {
    return trimmed.slice(1, -1);
  }
  return trimmed;
}

function splitList(value) {
  return String(value || "")
    .split(",")
    .map((part) => stripQuotes(part))
    .filter((part) => part !== "");
}

function truncateText(text, length) {
  const value = String(text || "");
  return value.length > length ? `${value.slice(0, Math.max(1, length - 1))}…` : value;
}

function normalizeChart(type, title, labels, values, unit) {
  const cleanValues = (values || [])
    .map((value) => Number(value))
    .filter((value) => Number.isFinite(value));
  if (!cleanValues.length) return null;
  let cleanLabels = (labels || []).map((label) => String(label ?? ""));
  if (cleanLabels.length < cleanValues.length) {
    cleanLabels = cleanLabels.concat(
      Array.from({ length: cleanValues.length - cleanLabels.length }, (_, i) =>
        String(cleanLabels.length + i + 1)
      )
    );
  }
  const cleanType = String(type || "bar").toLowerCase();
  return {
    type: ["bar", "hbar", "line", "pie", "doughnut"].includes(cleanType) ? cleanType : "bar",
    title: String(title || ""),
    labels: cleanLabels.slice(0, cleanValues.length),
    values: cleanValues,
    unit: String(unit || ""),
  };
}

function renderChartBlock(fence) {
  const language = (fence.language || "").toLowerCase();
  const code = fence.code || "";
  let spec = null;
  if (language === "chart") {
    try {
      spec = normalizeChartFromJson(JSON.parse(code.trim()));
    } catch {
      spec = null;
    }
  } else if (language === "mermaid") {
    spec = parseMermaidChart(code);
  }
  if (!spec) return null;
  try {
    return chartHtml(spec);
  } catch {
    return null;
  }
}

function normalizeChartFromJson(data) {
  if (!data || typeof data !== "object") return null;
  return normalizeChart(
    data.type || "bar",
    data.title || "",
    data.labels || [],
    data.values || [],
    data.unit || ""
  );
}

function parseMermaidChart(code) {
  const lines = code
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);
  if (!lines.length) return null;
  const first = lines[0].toLowerCase();
  if (first.startsWith("pie")) {
    let title = "";
    const labels = [];
    const values = [];
    for (const line of lines.slice(1)) {
      const titleMatch = line.match(/^title\s+(.+)$/i);
      if (titleMatch) {
        title = stripQuotes(titleMatch[1]);
        continue;
      }
      const slice = line.match(/^(?:"([^"]+)"|'([^']+)'|([^:]+?))\s*:\s*([0-9.]+)/);
      if (slice) {
        labels.push(slice[1] || slice[2] || slice[3].trim());
        values.push(parseFloat(slice[4]));
      }
    }
    if (!values.length) return null;
    return normalizeChart("pie", title, labels, values, "");
  }
  if (first.startsWith("xychart")) {
    let title = "";
    let labels = [];
    let bar = null;
    let lineSeries = null;
    for (const text of lines) {
      let match;
      if ((match = text.match(/^title\s+(.+)$/i))) title = stripQuotes(match[1]);
      else if ((match = text.match(/^x-axis\s+\[(.*)\]\s*$/i))) labels = splitList(match[1]);
      else if ((match = text.match(/^bar\s+\[(.*)\]\s*$/i)))
        bar = splitList(match[1]).map(Number);
      else if ((match = text.match(/^line\s+\[(.*)\]\s*$/i)))
        lineSeries = splitList(match[1]).map(Number);
    }
    if (bar && bar.length) return normalizeChart("bar", title, labels, bar, "");
    if (lineSeries && lineSeries.length)
      return normalizeChart("line", title, labels, lineSeries, "");
    return null;
  }
  return null;
}

function formatChartValue(value) {
  const number = Number(value);
  if (!Number.isFinite(number)) return "";
  if (Math.abs(number) >= 1000) {
    return `${(number / 1000).toFixed(1).replace(/\.0$/, "")}k`;
  }
  return Number.isInteger(number) ? String(number) : String(Math.round(number * 10) / 10);
}

function niceMax(value) {
  if (!(value > 0)) return 1;
  const power = Math.pow(10, Math.floor(Math.log10(value)));
  const normalized = value / power;
  const nice = normalized <= 1 ? 1 : normalized <= 2 ? 2 : normalized <= 2.5 ? 2.5 : normalized <= 5 ? 5 : 10;
  return nice * power;
}

function chartHtml(spec) {
  const title = spec.title ? `<figcaption>${escapeHtml(spec.title)}</figcaption>` : "";
  let body = "";
  if (spec.type === "pie" || spec.type === "doughnut") body = pieChartSvg(spec);
  else if (spec.type === "hbar") body = hbarChartSvg(spec);
  else if (spec.type === "line") body = axisChartSvg(spec, "line");
  else body = axisChartSvg(spec, "bar");
  const legend =
    spec.type === "pie" || spec.type === "doughnut" ? pieLegendHtml(spec) : "";
  return `<figure class="chart">${title}${body}${legend}</figure>`;
}

function axisChartSvg(spec, mode) {
  const width = 560;
  const height = 290;
  const left = 48;
  const right = 14;
  const top = 18;
  const bottom = height - 26;
  const plotWidth = width - left - right;
  const plotHeight = bottom - top;
  const max = niceMax(Math.max(...spec.values, 0));
  const ticks = 4;
  let grid = "";
  for (let i = 0; i <= ticks; i += 1) {
    const value = (max * i) / ticks;
    const y = bottom - (value / max) * plotHeight;
    grid += `<line x1="${left}" y1="${y}" x2="${width - right}" y2="${y}" stroke="#232838" stroke-width="1"/><text x="${left - 7}" y="${y + 3}" text-anchor="end" class="chart-tick">${formatChartValue(value)}</text>`;
  }
  const slot = plotWidth / spec.values.length;
  let marks = "";
  spec.values.forEach((value, i) => {
    const centerX = left + slot * i + slot / 2;
    if (mode === "bar") {
      const barHeight = (value / max) * plotHeight;
      const barWidth = Math.min(46, slot * 0.62);
      const x = centerX - barWidth / 2;
      const y = bottom - barHeight;
      marks += `<rect x="${x}" y="${y}" width="${barWidth}" height="${barHeight}" rx="5" fill="${CHART_COLORS[i % CHART_COLORS.length]}"/><text x="${centerX}" y="${y - 5}" text-anchor="middle" class="chart-value">${escapeHtml(formatChartValue(value))}</text>`;
    }
    marks += `<text x="${centerX}" y="${height - 8}" text-anchor="middle" class="chart-label">${escapeHtml(truncateText(spec.labels[i] || String(i + 1), 14))}</text>`;
  });
  let overlay = "";
  if (mode === "line") {
    const points = spec.values
      .map(
        (value, i) =>
          `${left + slot * i + slot / 2},${bottom - (value / max) * plotHeight}`
      )
      .join(" ");
    overlay = `<polyline points="${points}" fill="none" stroke="${CHART_COLORS[0]}" stroke-width="2.5" stroke-linejoin="round" stroke-linecap="round"/>`;
    spec.values.forEach((value, i) => {
      const centerX = left + slot * i + slot / 2;
      const centerY = bottom - (value / max) * plotHeight;
      overlay += `<circle cx="${centerX}" cy="${centerY}" r="3.5" fill="#0b0c10" stroke="${CHART_COLORS[0]}" stroke-width="2"/><text x="${centerX}" y="${centerY - 8}" text-anchor="middle" class="chart-value">${escapeHtml(formatChartValue(value))}</text>`;
    });
  }
  return `<svg class="chart-svg" viewBox="0 0 ${width} ${height}" role="img" aria-label="${escapeHtml(spec.title || "chart")}">${grid}${overlay}${marks}</svg>`;
}

function hbarChartSvg(spec) {
  const width = 560;
  const labelWidth = 118;
  const rowHeight = 30;
  const height = Math.max(150, spec.values.length * rowHeight + 28);
  const plotWidth = width - labelWidth - 54;
  const max = niceMax(Math.max(...spec.values, 0));
  let out = "";
  spec.values.forEach((value, i) => {
    const y = 8 + i * rowHeight;
    const barWidth = Math.max(2, (value / max) * plotWidth);
    out += `<text x="${labelWidth - 8}" y="${y + 13}" text-anchor="end" class="chart-label">${escapeHtml(truncateText(spec.labels[i] || "", 18))}</text>`;
    out += `<rect x="${labelWidth}" y="${y}" width="${barWidth}" height="18" rx="5" fill="${CHART_COLORS[i % CHART_COLORS.length]}"/>`;
    out += `<text x="${labelWidth + barWidth + 6}" y="${y + 13}" class="chart-value">${escapeHtml(formatChartValue(value))}</text>`;
  });
  return `<svg class="chart-svg" viewBox="0 0 ${width} ${height}" role="img" aria-label="${escapeHtml(spec.title || "chart")}">${out}</svg>`;
}

function pieChartSvg(spec) {
  const total = spec.values.reduce((sum, value) => sum + Math.max(0, value), 0) || 1;
  const centerX = 150;
  const centerY = 120;
  const radius = 96;
  const inner = spec.type === "doughnut" ? 54 : 0;
  let angle = -Math.PI / 2;
  let paths = "";
  spec.values.forEach((value, i) => {
    const fraction = Math.max(0, value) / total;
    const sweep = fraction * Math.PI * 2;
    const end = angle + sweep;
    const color = CHART_COLORS[i % CHART_COLORS.length];
    if (fraction >= 0.9999) {
      paths += inner
        ? `<circle cx="${centerX}" cy="${centerY}" r="${(radius + inner) / 2}" fill="none" stroke="${color}" stroke-width="${radius - inner}"/>`
        : `<circle cx="${centerX}" cy="${centerY}" r="${radius}" fill="${color}"/>`;
    } else {
      const x1 = centerX + radius * Math.cos(angle);
      const y1 = centerY + radius * Math.sin(angle);
      const x2 = centerX + radius * Math.cos(end);
      const y2 = centerY + radius * Math.sin(end);
      const large = sweep > Math.PI ? 1 : 0;
      let path;
      if (inner) {
        const innerX2 = centerX + inner * Math.cos(end);
        const innerY2 = centerY + inner * Math.sin(end);
        const innerX1 = centerX + inner * Math.cos(angle);
        const innerY1 = centerY + inner * Math.sin(angle);
        path = `M ${x1} ${y1} A ${radius} ${radius} 0 ${large} 1 ${x2} ${y2} L ${innerX2} ${innerY2} A ${inner} ${inner} 0 ${large} 0 ${innerX1} ${innerY1} Z`;
      } else {
        path = `M ${centerX} ${centerY} L ${x1} ${y1} A ${radius} ${radius} 0 ${large} 1 ${x2} ${y2} Z`;
      }
      paths += `<path d="${path}" fill="${color}"/>`;
    }
    angle = end;
  });
  return `<svg class="chart-svg chart-pie" viewBox="0 0 300 240" role="img" aria-label="${escapeHtml(spec.title || "chart")}">${paths}</svg>`;
}

function pieLegendHtml(spec) {
  const total = spec.values.reduce((sum, value) => sum + Math.max(0, value), 0) || 1;
  const items = spec.values
    .map((value, i) => {
      const percent = Math.round((Math.max(0, value) / total) * 100);
      const unit = spec.unit ? ` ${escapeHtml(spec.unit)}` : "";
      return `<li><span class="chart-dot" style="background:${CHART_COLORS[i % CHART_COLORS.length]}"></span><span class="chart-legend-label">${escapeHtml(spec.labels[i] || "")}</span><b>${escapeHtml(formatChartValue(value))}${unit} · ${percent}%</b></li>`;
    })
    .join("");
  return `<ul class="chart-legend">${items}</ul>`;
}

/* ---------- code highlighting (lightweight, dependency-free) ---------- */

const KEYWORD_SETS = {
  bash: "if then else elif fi for while until do done case esac function echo export local readonly declare return exit set shift trap in".split(" "),
  rust: "fn let mut pub struct enum impl trait for in if else match return use mod const static async await move ref type where crate super self loop while break continue".split(" "),
  javascript:
    "const let var function return if else for while new class import export from await async typeof instanceof in of switch case break continue throw try catch finally delete yield void do".split(" "),
  typescript:
    "const let var function return if else for while new class import export from await async typeof instanceof in of switch case break continue throw try catch finally interface type enum implements readonly public private protected abstract as keyof".split(" "),
  python:
    "def return if elif else for while import from class try except finally with as pass break continue lambda True False None and or not in is raise yield async await".split(" "),
  go: "func var const type struct interface map chan go defer return if else for range switch case break continue select package import".split(" "),
  sql: "select from where insert into values update delete join on group by order limit offset as and or not null create table primary key".split(" "),
};

function escapeRegExp(text) {
  return String(text).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function keywordSetFor(language) {
  const lang = (language || "").toLowerCase();
  const aliases = {
    js: "javascript",
    ts: "typescript",
    sh: "bash",
    zsh: "bash",
    py: "python",
    rs: "rust",
    golang: "go",
  };
  return KEYWORD_SETS[aliases[lang] || lang] || [];
}

function highlightCode(code, language) {
  const keywords = keywordSetFor(language);
  const stringsAndComments =
    '("(?:[^"\\\\]|\\\\.)*"|\'(?:[^\'\\\\]|\\\\.)*\'|`(?:[^`\\\\]|\\\\.)*`)|(//.*$|#.*$)';
  const source = keywords.length
    ? `${stringsAndComments}|(\\b\\d+(?:\\.\\d+)?\\b)|(\\b(?:${keywords.map(escapeRegExp).join("|")})\\b)`
    : `${stringsAndComments}|(\\b\\d+(?:\\.\\d+)?\\b)`;
  const regex = new RegExp(source, "gm");
  let html = "";
  let last = 0;
  let match;
  while ((match = regex.exec(code)) !== null) {
    html += escapeHtml(code.slice(last, match.index));
    const className = match[1]
      ? "tok-str"
      : match[2]
        ? "tok-com"
        : match[3]
          ? "tok-num"
          : "tok-kw";
    html += `<span class="${className}">${escapeHtml(match[0])}</span>`;
    last = match.index + match[0].length;
    if (match[0].length === 0) regex.lastIndex += 1;
  }
  html += escapeHtml(code.slice(last));
  return html;
}
