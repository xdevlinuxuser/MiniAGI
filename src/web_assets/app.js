/* MiniAGI Web — browser client.
   No dependencies: SSE over fetch, a small Markdown renderer, and the
   terminal-independent rendering of agent events. */

const state = {
  token: "",
  busy: false,
  streaming: false,
  cancelled: false,
  cancelledCardShown: false,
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
  queue: [],
  lastUserText: "",
  lastElapsedMs: null,
  abortController: null,
  providersCache: [],
  toolsCache: [],
  currentMode: "full",
  titleTimer: null,
  baseTitle: "MiniAGI Web",
};

const SLASH_COMMANDS = [
  { cmd: "/new", desc: "new chat", run: () => newChat() },
  { cmd: "/retry", desc: "re-run last message", run: () => retryLast() },
  { cmd: "/undo", desc: "undo last turn", run: () => undoTurn() },
  { cmd: "/compact", desc: "compact context", run: () => compactContext() },
  { cmd: "/export", desc: "download chat (.md)", run: () => exportCurrent() },
  { cmd: "/copy", desc: "copy conversation", run: () => copyConversation() },
  { cmd: "/clear", desc: "clear conversation", run: () => clearConversation() },
  { cmd: "/stop", desc: "stop current answer", run: () => stopRun() },
  { cmd: "/help", desc: "shortcuts & help", run: () => openHelp() },
];

const el = {};

document.addEventListener("DOMContentLoaded", init);

async function init() {
  cacheDom();
  bindEvents();
  applySettings();
  loadPersistedQueue();
  state.token = readToken();
  resizeInput();
  try {
    await loadStatus();
    loadProviders().catch(() => {});
    loadTools().catch(() => {});
    restoreDraft();
    window.setInterval(silentRefresh, 20000);
  } catch (error) {
    if (!state.token) {
      showUnlock("Access token required.");
    } else {
      showToast(error.message);
    }
  }
}

async function silentRefresh() {
  if (document.hidden || state.busy || state.streaming) return;
  try {
    const data = await (await api("/api/status")).json();
    applyStatus(data);
    await loadSessions();
  } catch {
    /* the unlock/offline handling surfaces real problems */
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
  el.providerSelect = document.getElementById("providerSelect");
  el.modelInput = document.getElementById("modelInput");
  el.modelList = document.getElementById("modelList");
  el.modeSelect = document.getElementById("modeSelect");
  el.tokenTotal = document.getElementById("tokenTotal");
  el.toolsCount = document.getElementById("toolsCount");
  el.uptimeText = document.getElementById("uptimeText");
  el.themeToggle = document.getElementById("themeToggle");
  el.fontToggle = document.getElementById("fontToggle");
  el.wrapToggle = document.getElementById("wrapToggle");
  el.sidebarCollapse = document.getElementById("sidebarCollapse");
  el.undoBtn = document.getElementById("undoBtn");
  el.retryBtn = document.getElementById("retryBtn");
  el.compactBtn = document.getElementById("compactBtn");
  el.exportBtn = document.getElementById("exportBtn");
  el.copyConvBtn = document.getElementById("copyConvBtn");
  el.clearBtn = document.getElementById("clearBtn");
  el.retryButton = document.getElementById("retryButton");
  el.findToggle = document.getElementById("findToggle");
  el.findBar = document.getElementById("findBar");
  el.findInput = document.getElementById("findInput");
  el.findCount = document.getElementById("findCount");
  el.findClose = document.getElementById("findClose");
  el.helpButton = document.getElementById("helpButton");
  el.helpModal = document.getElementById("helpModal");
  el.helpClose = document.getElementById("helpClose");
  el.helpTools = document.getElementById("helpTools");
  el.queueBar = document.getElementById("queueBar");
  el.queueList = document.getElementById("queueList");
  el.queueClear = document.getElementById("queueClear");
  el.slashHints = document.getElementById("slashHints");
  el.charHint = document.getElementById("charHint");
  el.welcomeRuntime = document.getElementById("welcomeRuntime");
  el.stopFromPermission = document.getElementById("stopFromPermission");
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
    if (!text) return;
    const slash = SLASH_COMMANDS.find(
      (entry) => entry.cmd === text.split(/\s+/)[0].toLowerCase()
    );
    el.input.value = "";
    resizeInput();
    updateCharHint();
    saveDraft();
    hideSlashHints();
    if (slash && !state.busy) {
      slash.run();
      return;
    }
    if (state.busy) {
      enqueue(text);
      return;
    }
    sendMessage(text);
  });

  el.input.addEventListener("input", () => {
    resizeInput();
    updateCharHint();
    saveDraft();
    renderSlashHints();
  });
  el.input.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      el.composer.requestSubmit();
    }
  });

  document.querySelectorAll(".suggestions button").forEach((button) => {
    button.addEventListener("click", () => {
      const prompt = button.dataset.prompt || "";
      if (state.busy) {
        enqueue(prompt);
        return;
      }
      el.input.value = prompt;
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

  el.undoBtn.addEventListener("click", undoTurn);
  el.retryBtn.addEventListener("click", retryLast);
  el.retryButton.addEventListener("click", retryLast);
  el.compactBtn.addEventListener("click", compactContext);
  el.exportBtn.addEventListener("click", exportCurrent);
  el.copyConvBtn.addEventListener("click", copyConversation);
  el.clearBtn.addEventListener("click", clearConversation);
  el.providerSelect.addEventListener("change", onProviderChange);
  el.modelInput.addEventListener("change", () => {
    const provider = el.providerSelect.value;
    const model = el.modelInput.value.trim();
    if (provider && model) switchProvider(provider, model);
  });
  el.modeSelect.addEventListener("change", () => switchMode(el.modeSelect.value));
  el.themeToggle.addEventListener("click", toggleTheme);
  el.fontToggle.addEventListener("click", cycleFont);
  el.wrapToggle.addEventListener("click", toggleWrap);
  el.sidebarCollapse.addEventListener("click", () => {
    document.getElementById("app").classList.add("sidebar-collapsed");
  });
  el.findToggle.addEventListener("click", toggleFind);
  el.findClose.addEventListener("click", () => toggleFind(false));
  el.findInput.addEventListener("input", applyFind);
  el.helpButton.addEventListener("click", openHelp);
  el.helpClose.addEventListener("click", closeHelp);
  el.helpModal.addEventListener("click", (event) => {
    if (event.target === el.helpModal) closeHelp();
  });
  el.stopFromPermission.addEventListener("click", stopRun);
  el.queueClear.addEventListener("click", clearQueue);

  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) stopTitleFlash();
  });
  window.addEventListener("offline", () => {
    el.statusDot.classList.add("error");
    setStatus("Offline — answers pause until you reconnect");
  });
  window.addEventListener("online", () => {
    el.statusDot.classList.remove("error");
    setStatus(state.busy ? "Working…" : "Ready");
    showToast("Back online.");
    if (!state.streaming) loadStatus().catch(() => {});
  });

  window.addEventListener("keydown", (event) => {
    const tag = (document.activeElement && document.activeElement.tagName) || "";
    const typing = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
    if (!el.permissionModal.hidden && !typing) {
      if (event.key.toLowerCase() === "a") {
        respondPermission("allow");
        return;
      }
      if (event.key.toLowerCase() === "d") {
        respondPermission("deny");
        return;
      }
    }
    if (event.key === "Escape") {
      if (!el.helpModal.hidden) {
        closeHelp();
        return;
      }
      if (!el.findBar.hidden) {
        toggleFind(false);
        return;
      }
      if (state.busy) {
        stopRun();
        return;
      }
      closeSidebar();
      return;
    }
    const mod = event.metaKey || event.ctrlKey;
    if (mod && event.key.toLowerCase() === "n") {
      event.preventDefault();
      newChat();
      return;
    }
    if (mod && event.key.toLowerCase() === "k") {
      event.preventDefault();
      openSidebar();
      el.sessionSearch.focus();
      el.sessionSearch.select();
      return;
    }
    if (event.key === "/" && !typing) {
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
  const previousSessionId = state.currentSessionId;
  state.currentSessionId = data.session ? data.session.id : null;
  if (data.provider_name && el.providerSelect) {
    if ([...el.providerSelect.options].some((o) => o.value === data.provider_name)) {
      el.providerSelect.value = data.provider_name;
    }
  }
  if (data.model && el.modelInput && document.activeElement !== el.modelInput) {
    el.modelInput.value = data.model;
  }
  if (data.mode) {
    state.currentMode = data.mode;
    if (el.modeSelect && document.activeElement !== el.modeSelect) {
      el.modeSelect.value = data.mode;
    }
  }
  el.modePill.textContent = data.mode || "full";
  el.sessionTitle.textContent =
    (data.session && data.session.title) || "New conversation";
  const count = (data.session && data.session.messages) || 0;
  el.sessionMeta.textContent = `${count} message${count === 1 ? "" : "s"} · ${data.home || ""}`;
  const usage = (data.session && data.session.usage) || {};
  const tokens = usage.total_tokens || 0;
  el.tokenTotal.textContent = formatTokens(tokens);
  el.tokenHint.textContent = `${formatTokens(tokens)} tokens · ${formatTokens(
    usage.prompt_tokens || 0
  )} prompt · ${formatTokens(usage.completion_tokens || 0)} done`;
  if (data.tools) el.toolsCount.textContent = String(data.tools);
  if (typeof data.uptime_secs === "number") {
    el.uptimeText.textContent = formatUptime(data.uptime_secs);
  }
  el.version.textContent = `MiniAGI Web ${data.version || ""}`;
  if (el.welcomeRuntime) {
    el.welcomeRuntime.textContent =
      `${data.provider || ""} · ${data.model || ""} · ${data.mode || ""} · ${data.tools || ""} tools`;
  }
  state.baseTitle = `${(data.session && data.session.title) || "MiniAGI Web"} · MiniAGI Web`;
  if (!document.hidden) document.title = state.baseTitle;
  const messages = Array.isArray(data.messages) ? data.messages : [];
  const lastUser = [...messages].reverse().find((m) => m && m.role === "user");
  state.lastUserText = lastUser ? lastUser.content || "" : "";
  if (el.retryButton) el.retryButton.disabled = !state.lastUserText;
  if (previousSessionId !== state.currentSessionId) restoreDraft();
}

function formatUptime(totalSeconds) {
  const seconds = Math.floor(totalSeconds);
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  if (hours < 48) return `${hours}h ${minutes % 60}m`;
  return `${Math.floor(hours / 24)}d ${hours % 24}h`;
}

function relTime(iso) {
  if (!iso) return "";
  const then = new Date(iso).getTime();
  if (Number.isNaN(then)) return formatDate(iso);
  const diff = Date.now() - then;
  if (diff < 0) return "now";
  const minutes = Math.floor(diff / 60000);
  if (minutes < 1) return "now";
  if (minutes < 60) return `${minutes}m ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h ago`;
  const days = Math.floor(hours / 24);
  if (days < 7) return `${days}d ago`;
  return formatDate(iso);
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
    const row = document.createElement("div");
    row.className = "session-row";
    if (session.id === state.currentSessionId) row.classList.add("active");

    const button = document.createElement("button");
    button.type = "button";
    button.className = "session-item";
    if (session.id === state.currentSessionId) button.classList.add("active");
    const title = document.createElement("strong");
    title.textContent = session.title || "Untitled";
    const meta = document.createElement("span");
    meta.textContent = `${relTime(session.updated)} · ${formatTokens(session.tokens || 0)} tok`;
    button.append(title, meta);
    button.addEventListener("click", () => resumeSession(session.id));

    const actions = document.createElement("div");
    actions.className = "session-actions";
    const renameBtn = document.createElement("button");
    renameBtn.type = "button";
    renameBtn.textContent = "✎";
    renameBtn.title = "Rename session";
    renameBtn.setAttribute("aria-label", "Rename session");
    renameBtn.addEventListener("click", (event) => {
      event.stopPropagation();
      renameSession(session);
    });
    const exportBtn = document.createElement("button");
    exportBtn.type = "button";
    exportBtn.textContent = "⬇";
    exportBtn.title = "Export session (.md)";
    exportBtn.setAttribute("aria-label", "Export session");
    exportBtn.addEventListener("click", (event) => {
      event.stopPropagation();
      exportSession(session.id);
    });
    const deleteBtn = document.createElement("button");
    deleteBtn.type = "button";
    deleteBtn.className = "danger";
    deleteBtn.textContent = "🗑";
    deleteBtn.title = "Delete session";
    deleteBtn.setAttribute("aria-label", "Delete session");
    deleteBtn.addEventListener("click", (event) => {
      event.stopPropagation();
      deleteSession(session);
    });
    actions.append(renameBtn, exportBtn, deleteBtn);
    row.append(button, actions);
    el.sessionList.append(row);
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
  if (state.busy) {
    enqueue(text);
    return;
  }
  hideWelcome();
  state.turn = createTurn();
  state.toolCards = [];
  state.hadAssistant = false;
  state.cancelled = false;
  state.cancelledCardShown = false;
  state.lastUserText = text;
  state.turn.append(userRow(text));
  await streamChat("/api/chat", { message: text });
}

async function retryLast() {
  if (state.busy) {
    showToast("Wait for the current answer or press Stop.");
    return;
  }
  const text = state.lastUserText;
  if (!text) {
    showToast("Nothing to retry yet — send a message first.");
    return;
  }
  hideWelcome();
  const turns = el.messages.querySelectorAll(".turn");
  if (turns.length) turns[turns.length - 1].remove();
  state.turn = createTurn();
  state.toolCards = [];
  state.hadAssistant = false;
  state.cancelled = false;
  state.cancelledCardShown = false;
  state.turn.append(userRow(text));
  await streamChat("/api/retry", {});
}

async function streamChat(path, payload) {
  state.streaming = true;
  const isRetry = path === "/api/retry";
  setBusy(true, isRetry ? "Retrying…" : "Thinking…");
  showThinking(isRetry ? "Retrying…" : "Thinking…");
  scrollBottom(true);
  state.abortController =
    typeof AbortController !== "undefined" ? new AbortController() : null;

  try {
    const response = await api(path, {
      method: "POST",
      headers: { "Accept": "text/event-stream" },
      body: JSON.stringify(payload),
      signal: state.abortController ? state.abortController.signal : undefined,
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
    if (error && error.name === "AbortError") {
      state.cancelled = true;
      appendCancelledCard();
    } else if (error.message !== "unauthorized") {
      appendErrorCard(error.message);
    }
  } finally {
    state.streaming = false;
    state.abortController = null;
    hideThinking();
    setBusy(false, "Ready");
    state.turn = null;
    state.pendingPermissionId = null;
    el.permissionModal.hidden = true;
    loadSessions().catch(() => {});
    if (!state.queue.length && window.innerWidth > 900) {
      try {
        el.input.focus({ preventScroll: true });
      } catch {
        el.input.focus();
      }
    }
    processQueue();
  }
}

function enqueue(text) {
  const value = String(text || "").trim();
  if (!value) return;
  state.queue.push(value);
  persistQueue();
  renderQueue();
  showToast(`Queued — ${state.queue.length} waiting. It sends when the current answer finishes.`);
}

function clearQueue(silent = false) {
  if (!state.queue.length) return;
  state.queue = [];
  persistQueue();
  renderQueue();
  if (!silent) showToast("Queue cleared.");
}

function processQueue() {
  if (state.busy || state.streaming || !state.queue.length) return;
  const next = state.queue.shift();
  persistQueue();
  renderQueue();
  sendMessage(next);
}

function persistQueue() {
  try {
    localStorage.setItem("miniagi_web_queue", JSON.stringify(state.queue));
  } catch {
    /* storage unavailable */
  }
}

function loadPersistedQueue() {
  try {
    const parsed = JSON.parse(localStorage.getItem("miniagi_web_queue") || "[]");
    if (Array.isArray(parsed)) state.queue = parsed.filter((x) => typeof x === "string");
  } catch {
    state.queue = [];
  }
  renderQueue();
}

function renderQueue() {
  if (!el.queueBar) return;
  el.queueBar.hidden = !state.queue.length;
  el.queueList.innerHTML = "";
  state.queue.forEach((item, index) => {
    const chip = document.createElement("span");
    chip.className = "queue-chip";
    const label = document.createElement("span");
    label.textContent = truncateText(item, 42);
    label.title = item;
    const remove = document.createElement("button");
    remove.type = "button";
    remove.textContent = "×";
    remove.title = "Remove from queue";
    remove.setAttribute("aria-label", "Remove queued message");
    remove.addEventListener("click", () => {
      state.queue.splice(index, 1);
      persistQueue();
      renderQueue();
    });
    chip.append(label, remove);
    el.queueList.append(chip);
  });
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
        appendCancelledCard();
      } else {
        appendErrorCard(payload.message || "The request failed.");
      }
      break;
    default:
      break;
  }
}

function handleDone(payload) {
  hideThinking();
  if (typeof payload.elapsed_ms === "number") state.lastElapsedMs = payload.elapsed_ms;
  if (!state.hadAssistant && payload.text) appendAssistant(payload.text);
  if (payload.cancelled && !state.cancelled) {
    state.cancelled = true;
    appendCancelledCard();
  }
  if (document.hidden) flashTitle();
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
  if (!state.busy && !state.streaming) return;
  el.stopButton.disabled = true;
  el.permissionModal.hidden = true;
  state.pendingPermissionId = null;
  clearQueue(true);
  setStatus("Stopping…");
  if (state.abortController) {
    try {
      state.abortController.abort();
    } catch {
      /* already aborted */
    }
  }
  try {
    await api("/api/cancel", { method: "POST", body: "{}" });
  } catch (error) {
    if (error.message !== "unauthorized") showToast(error.message);
  }
}

function fmtElapsed(ms) {
  if (typeof ms !== "number" || !Number.isFinite(ms)) return "";
  const seconds = ms / 1000;
  if (seconds < 60) return `after ${seconds.toFixed(1)}s`;
  const minutes = Math.floor(seconds / 60);
  const rest = Math.floor(seconds % 60);
  return `after ${minutes}m ${rest}s`;
}

function appendCancelledCard() {
  if (state.cancelledCardShown) return;
  state.cancelledCardShown = true;
  hideThinking();
  const card = document.createElement("div");
  card.className = "cancelled-card";

  const icon = document.createElement("span");
  icon.className = "cancelled-icon";
  icon.textContent = "⏹";

  const body = document.createElement("div");
  body.className = "cancelled-body";
  const strong = document.createElement("strong");
  strong.textContent = "Response cancelled";
  const sub = document.createElement("span");
  const elapsed = fmtElapsed(state.lastElapsedMs);
  sub.textContent = elapsed
    ? `Stopped ${elapsed}. Nothing after that point was kept — retry or undo the turn.`
    : "Stopped. Retry the last message, or undo the turn to edit it.";
  body.append(strong, sub);

  const actions = document.createElement("div");
  actions.className = "cancelled-actions";
  const retry = document.createElement("button");
  retry.type = "button";
  retry.className = "button primary";
  retry.textContent = "↻ Retry";
  retry.addEventListener("click", retryLast);
  const undo = document.createElement("button");
  undo.type = "button";
  undo.className = "button ghost";
  undo.textContent = "↩ Undo turn";
  undo.addEventListener("click", undoTurn);
  actions.append(retry, undo);

  card.append(icon, body, actions);
  (state.turn || el.messages).append(card);
  scrollBottom();
}

function appendErrorCard(message) {
  hideThinking();
  const card = document.createElement("div");
  card.className = "error-card";
  const icon = document.createElement("span");
  icon.className = "cancelled-icon";
  icon.textContent = "⚠️";
  const body = document.createElement("div");
  body.className = "cancelled-body";
  const strong = document.createElement("strong");
  strong.textContent = "Something went wrong";
  const sub = document.createElement("span");
  sub.textContent = message || "The request failed.";
  body.append(strong, sub);
  const actions = document.createElement("div");
  actions.className = "cancelled-actions";
  const retry = document.createElement("button");
  retry.type = "button";
  retry.className = "button primary";
  retry.textContent = "↻ Retry";
  retry.addEventListener("click", retryLast);
  actions.append(retry);
  card.append(icon, body, actions);
  (state.turn || el.messages).append(card);
  scrollBottom();
}

function flashTitle() {
  stopTitleFlash();
  let on = false;
  state.titleTimer = window.setInterval(() => {
    on = !on;
    document.title = on ? "● MiniAGI Web — done" : state.baseTitle;
  }, 900);
  window.setTimeout(stopTitleFlash, 8000);
}

function stopTitleFlash() {
  if (state.titleTimer) {
    window.clearInterval(state.titleTimer);
    state.titleTimer = null;
  }
  if (!document.hidden) document.title = state.baseTitle;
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

function userRow(text, ts) {
  const row = document.createElement("div");
  row.className = "message user";
  const avatar = document.createElement("div");
  avatar.className = "avatar";
  avatar.textContent = "you";
  const body = document.createElement("div");
  body.className = "msg-body";
  const bubble = document.createElement("div");
  bubble.className = "bubble";
  bubble.textContent = text;
  const actions = document.createElement("div");
  actions.className = "msg-actions";
  const time = document.createElement("span");
  time.className = "msg-time";
  time.textContent = formatTime(ts);
  const copyButton = smallCopyButton(text);
  actions.append(time, copyButton);
  body.append(bubble, actions);
  row.append(avatar, body);
  return row;
}

function smallCopyButton(text) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "msg-copy";
  button.textContent = "Copy";
  button.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(text);
      button.textContent = "Copied";
    } catch {
      button.textContent = "Failed";
    }
    setTimeout(() => {
      button.textContent = "Copy";
    }, 1600);
  });
  return button;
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
  const copyButton = smallCopyButton(text);
  const chars = document.createElement("span");
  chars.className = "msg-time";
  chars.textContent = `${String(text).length} chars`;
  const rawButton = document.createElement("button");
  rawButton.type = "button";
  rawButton.className = "msg-copy";
  rawButton.textContent = "Raw";
  rawButton.addEventListener("click", () => {
    const raw = bubble.classList.toggle("raw-mode");
    if (raw) {
      bubble.textContent = text;
      rawButton.textContent = "Rendered";
    } else {
      bubble.innerHTML = renderMarkdown(text);
      rawButton.textContent = "Raw";
      decorateCodeBlocks(bubble);
    }
  });
  actions.append(time, chars, copyButton, rawButton);
  body.append(bubble, actions);
  row.append(avatar, body);

  decorateCodeBlocks(bubble);

  return row;
}

function decorateCodeBlocks(bubble) {
  bubble.querySelectorAll("pre").forEach((pre) => {
    if (pre.querySelector(".copy-code")) return;
    const code = pre.querySelector("code");
    const langClass = code
      ? [...code.classList].find((c) => c.startsWith("language-"))
      : null;
    if (langClass) {
      const label = document.createElement("span");
      label.className = "code-lang";
      label.textContent = langClass.slice("language-".length);
      pre.append(label);
    }
    const button = document.createElement("button");
    button.type = "button";
    button.className = "copy-code";
    button.textContent = "Copy";
    button.addEventListener("click", async () => {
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
  const outputCopy = document.createElement("button");
  outputCopy.type = "button";
  outputCopy.className = "msg-copy";
  outputCopy.textContent = "Copy output";
  outputCopy.hidden = true;
  outputCopy.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(outputPre.textContent || "");
      outputCopy.textContent = "Copied";
    } catch {
      outputCopy.textContent = "Failed";
    }
    setTimeout(() => {
      outputCopy.textContent = "Copy output";
    }, 1600);
  });
  body.append(argsLabel, argsPre, outputLabel, outputPre, outputCopy);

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
    head,
    body,
    icon,
    stateLabel,
    outputLabel,
    outputPre,
    outputCopy,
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
  if (record.outputCopy) record.outputCopy.hidden = false;
  record.outputPre.textContent = output || "(no output)";
  if (String(output || "").length > 1200 && record.body) {
    record.body.hidden = true;
    if (record.head) record.head.setAttribute("aria-expanded", "false");
  }
}

function renderMessages(messages) {
  el.messages
    .querySelectorAll(".turn, .message, .tool-card, .system-row, .thinking, .cancelled-card, .error-card")
    .forEach((node) => node.remove());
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
      el.messages.append(userRow(item.content || "", item.ts));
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
  applyFind();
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
  const app = document.getElementById("app");
  if (app.classList.contains("sidebar-collapsed") && window.innerWidth > 900) {
    app.classList.remove("sidebar-collapsed");
    return;
  }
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

/* ---------- v5.3: switching, session actions, settings, find ---------- */

async function loadProviders() {
  const data = await (await api("/api/providers")).json();
  state.providersCache = Array.isArray(data.providers) ? data.providers : [];
  el.providerSelect.innerHTML = "";
  for (const provider of state.providersCache) {
    const option = document.createElement("option");
    option.value = provider.id;
    option.textContent = provider.label || provider.id;
    el.providerSelect.append(option);
  }
  if (data.current_provider) el.providerSelect.value = data.current_provider;
  if (data.current_model && !el.modelInput.value) {
    el.modelInput.value = data.current_model;
  }
  fillModelList(el.providerSelect.value);
}

async function loadTools() {
  const data = await (await api("/api/tools")).json();
  state.toolsCache = Array.isArray(data.tools) ? data.tools : [];
  if (el.toolsCount) el.toolsCount.textContent = String(state.toolsCache.length);
  if (el.helpTools) el.helpTools.textContent = `Tools available: ${state.toolsCache.length}`;
}

function fillModelList(providerId) {
  const def = state.providersCache.find((p) => p.id === providerId);
  el.modelList.innerHTML = "";
  if (!def) return;
  for (const model of def.models || []) {
    const option = document.createElement("option");
    option.value = model;
    el.modelList.append(option);
  }
}

function onProviderChange() {
  const id = el.providerSelect.value;
  fillModelList(id);
  const def = state.providersCache.find((p) => p.id === id);
  if (def && def.default_model) el.modelInput.value = def.default_model;
  switchProvider(id, el.modelInput.value.trim());
}

async function switchProvider(provider, model) {
  if (state.busy) {
    showToast("Stop the current answer before switching providers.");
    await loadProviders().catch(() => {});
    return;
  }
  try {
    const data = await (
      await api("/api/provider", {
        method: "POST",
        body: JSON.stringify({ provider, model: model || undefined }),
      })
    ).json();
    applyStatus(data);
    showToast(`Switched to ${data.provider} · ${data.model}`);
  } catch (error) {
    showToast(error.message);
    loadProviders().catch(() => {});
  }
}

async function switchMode(mode) {
  if (mode === state.currentMode) return;
  if (
    mode === "full" &&
    !window.confirm(
      "Full mode lets MiniAGI run tools on this machine without asking. Switch to full?"
    )
  ) {
    el.modeSelect.value = state.currentMode;
    return;
  }
  try {
    const data = await (
      await api("/api/mode", { method: "POST", body: JSON.stringify({ mode }) })
    ).json();
    applyStatus(data);
    showToast(`Permission mode: ${mode}`);
  } catch (error) {
    showToast(error.message);
    el.modeSelect.value = state.currentMode;
  }
}

async function undoTurn() {
  if (state.busy) {
    showToast("Wait for the current answer or press Stop.");
    return;
  }
  try {
    const data = await (await api("/api/undo", { method: "POST", body: "{}" })).json();
    applyStatus(data);
    renderMessages(data.messages || []);
    if (data.removed) {
      el.input.value = data.removed;
      resizeInput();
      updateCharHint();
      saveDraft();
      el.input.focus();
      showToast("Last turn removed and restored to the composer.");
    } else {
      showToast("Nothing to undo.");
    }
    loadSessions().catch(() => {});
  } catch (error) {
    showToast(error.message);
  }
}

async function compactContext() {
  if (state.busy) {
    showToast("Wait for the current answer or press Stop.");
    return;
  }
  try {
    const data = await (await api("/api/compact", { method: "POST", body: "{}" })).json();
    applyStatus(data);
    renderMessages(data.messages || []);
    const c = data.compacted || {};
    showToast(`Context compacted: ${c.before ?? "?"} → ${c.after ?? "?"} messages.`);
  } catch (error) {
    showToast(error.message);
  }
}

async function clearConversation() {
  if (state.busy) {
    showToast("Wait for the current answer or press Stop.");
    return;
  }
  if (!window.confirm("Clear this conversation? The session stays, its messages are removed.")) {
    return;
  }
  try {
    const data = await (await api("/api/clear", { method: "POST", body: "{}" })).json();
    applyStatus(data);
    renderMessages([]);
    showWelcome();
    showToast("Conversation cleared.");
    loadSessions().catch(() => {});
  } catch (error) {
    showToast(error.message);
  }
}

async function renameSession(session) {
  const title = window.prompt("Session title", session.title || "");
  if (title === null) return;
  const trimmed = title.trim();
  if (!trimmed) return;
  try {
    const data = await (
      await api("/api/rename", {
        method: "POST",
        body: JSON.stringify({ id: session.id, title: trimmed }),
      })
    ).json();
    if (data.session && data.session.id === session.id) applyStatus(data);
    await loadSessions();
    showToast("Session renamed.");
  } catch (error) {
    showToast(error.message);
  }
}

async function deleteSession(session) {
  if (
    !window.confirm(
      `Delete session "${session.title || "Untitled"}" permanently? This cannot be undone.`
    )
  ) {
    return;
  }
  try {
    const data = await (
      await api("/api/delete", {
        method: "POST",
        body: JSON.stringify({ id: session.id }),
      })
    ).json();
    applyStatus(data);
    await loadSessions();
    if (data.deleted && data.session && data.session.id !== data.deleted) {
      renderMessages(data.messages || []);
    }
    showToast("Session deleted.");
  } catch (error) {
    showToast(error.message);
  }
}

function exportSession(id) {
  const target = id || state.currentSessionId;
  if (!target) {
    showToast("No session to export yet.");
    return;
  }
  const a = document.createElement("a");
  a.href = `/api/export?id=${encodeURIComponent(target)}&token=${encodeURIComponent(state.token)}`;
  a.download = `miniagi-${target}.md`;
  document.body.append(a);
  a.click();
  a.remove();
}

function exportCurrent() {
  exportSession(state.currentSessionId);
}

async function copyConversation() {
  try {
    const text = await (await api("/api/export")).text();
    await navigator.clipboard.writeText(text);
    showToast("Conversation copied as Markdown.");
  } catch (error) {
    showToast(error.message);
  }
}

/* ---------- settings: theme, font size, code wrap ---------- */

function applySettings() {
  let theme = "dark";
  try {
    theme =
      localStorage.getItem("miniagi_theme") ||
      (window.matchMedia && window.matchMedia("(prefers-color-scheme: light)").matches
        ? "light"
        : "dark");
  } catch {
    /* keep dark */
  }
  document.documentElement.dataset.theme = theme;
  if (el.themeToggle) el.themeToggle.textContent = theme === "light" ? "🌙" : "☀️";

  let font = "md";
  try {
    font = localStorage.getItem("miniagi_font") || "md";
  } catch {
    /* keep md */
  }
  document.body.classList.toggle("fs-sm", font === "sm");
  document.body.classList.toggle("fs-lg", font === "lg");

  let wrap = false;
  try {
    wrap = localStorage.getItem("miniagi_wrap") === "1";
  } catch {
    /* keep off */
  }
  document.body.classList.toggle("wrap-code", wrap);
  if (el.wrapToggle) el.wrapToggle.setAttribute("aria-pressed", String(wrap));
}

function toggleTheme() {
  const next = document.documentElement.dataset.theme === "light" ? "dark" : "light";
  try {
    localStorage.setItem("miniagi_theme", next);
  } catch {
    /* ignore */
  }
  applySettings();
}

function cycleFont() {
  const currently = document.body.classList.contains("fs-sm")
    ? "sm"
    : document.body.classList.contains("fs-lg")
      ? "lg"
      : "md";
  const next = currently === "sm" ? "md" : currently === "md" ? "lg" : "sm";
  try {
    localStorage.setItem("miniagi_font", next);
  } catch {
    /* ignore */
  }
  applySettings();
  showToast(`Text size: ${next === "sm" ? "small" : next === "lg" ? "large" : "medium"}`);
}

function toggleWrap() {
  const on = !document.body.classList.contains("wrap-code");
  try {
    localStorage.setItem("miniagi_wrap", on ? "1" : "0");
  } catch {
    /* ignore */
  }
  applySettings();
}

/* ---------- drafts ---------- */

function draftKey() {
  return `miniagi_draft_${state.currentSessionId || "new"}`;
}

function saveDraft() {
  try {
    const value = el.input.value;
    if (value) localStorage.setItem(draftKey(), value);
    else localStorage.removeItem(draftKey());
  } catch {
    /* ignore */
  }
}

function restoreDraft() {
  if (!el.input || el.input.value) return;
  try {
    const draft = localStorage.getItem(draftKey());
    if (draft) {
      el.input.value = draft;
      resizeInput();
      updateCharHint();
    }
  } catch {
    /* ignore */
  }
}

function updateCharHint() {
  if (!el.charHint) return;
  const value = el.input.value || "";
  if (!value) {
    el.charHint.textContent = "";
    return;
  }
  const est = Math.max(1, Math.ceil(value.length / 4));
  el.charHint.textContent = `${value.length} chars · ~${formatTokens(est)} tok draft`;
}

/* ---------- slash hints ---------- */

function renderSlashHints() {
  if (!el.slashHints) return;
  const value = el.input.value || "";
  if (!value.startsWith("/") || /\s/.test(value)) {
    hideSlashHints();
    return;
  }
  const needle = value.toLowerCase();
  const matches = SLASH_COMMANDS.filter((c) => c.cmd.startsWith(needle));
  if (!matches.length) {
    hideSlashHints();
    return;
  }
  el.slashHints.innerHTML = "";
  for (const entry of matches) {
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = `${entry.cmd} — ${entry.desc}`;
    button.addEventListener("click", () => {
      el.input.value = "";
      resizeInput();
      updateCharHint();
      hideSlashHints();
      entry.run();
    });
    el.slashHints.append(button);
  }
  el.slashHints.hidden = false;
}

function hideSlashHints() {
  if (el.slashHints) el.slashHints.hidden = true;
}

/* ---------- find in conversation ---------- */

function toggleFind(force) {
  const show = typeof force === "boolean" ? force : el.findBar.hidden;
  el.findBar.hidden = !show;
  if (show) {
    el.findInput.focus();
    el.findInput.select();
  } else {
    el.findInput.value = "";
    applyFind();
    el.input.focus();
  }
}

function applyFind() {
  if (!el.messages) return;
  const query = ((el.findInput && el.findInput.value) || "").trim().toLowerCase();
  const rows = el.messages.querySelectorAll(
    ".turn, .message:not(.turn .message), .tool-card, .system-row, .cancelled-card, .error-card"
  );
  let matches = 0;
  rows.forEach((row) => {
    if (!query) {
      row.classList.remove("hidden-by-find");
      return;
    }
    const hit = (row.textContent || "").toLowerCase().includes(query);
    row.classList.toggle("hidden-by-find", !hit);
    if (hit) matches += 1;
  });
  if (el.findCount) {
    el.findCount.textContent = query
      ? `${matches} match${matches === 1 ? "" : "es"}`
      : "";
  }
}

/* ---------- help ---------- */

function openHelp() {
  el.helpModal.hidden = false;
}

function closeHelp() {
  el.helpModal.hidden = true;
}
