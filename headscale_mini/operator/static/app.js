(() => {
  "use strict";

  const byId = (id) => document.getElementById(id);
  const elements = {
    modePill: byId("mode-pill"),
    healthIndicator: byId("health-indicator"),
    healthText: byId("health-text"),
    labBanner: byId("lab-banner"),
    statTotal: byId("stat-total"),
    statEnrolled: byId("stat-enrolled"),
    statReady: byId("stat-ready"),
    navCount: byId("nav-count"),
    mintForm: byId("mint-form"),
    mintName: byId("mint-name"),
    mintCount: byId("mint-count"),
    mintHint: byId("mint-hint"),
    mintButton: byId("mint-button"),
    inviteSearch: byId("invite-search"),
    statusFilter: byId("status-filter"),
    refreshButton: byId("refresh-button"),
    listCaption: byId("list-caption"),
    listStatus: byId("list-status"),
    inviteList: byId("invite-list"),
    emptyState: byId("empty-state"),
    emptyTitle: byId("empty-title"),
    emptyCopy: byId("empty-copy"),
    browserIssueButton: byId("browser-issue-button"),
    browserCaption: byId("browser-caption"),
    browserNote: byId("browser-note"),
    browserInviteList: byId("browser-invite-list"),
    browserEmpty: byId("browser-empty"),
    browserCodeDialog: byId("browser-code-dialog"),
    browserCodeValue: byId("browser-code-value"),
    browserCodeCopy: byId("browser-code-copy"),
    browserCodeClose: byId("browser-code-close"),
    browserCodeDone: byId("browser-code-done"),
    detailDialog: byId("detail-dialog"),
    detailClose: byId("detail-close"),
    detailSerial: byId("detail-serial"),
    detailMonogram: byId("detail-monogram"),
    detailTitle: byId("detail-title"),
    detailStatus: byId("detail-status"),
    detailNameForm: byId("edit-name-form"),
    detailName: byId("detail-name"),
    detailNameCount: byId("detail-name-count"),
    saveNameButton: byId("save-name-button"),
    editHint: byId("edit-hint"),
    detailCreated: byId("detail-created"),
    detailSize: byId("detail-size"),
    detailSha: byId("detail-sha"),
    codePanel: byId("code-panel"),
    codeHint: byId("code-hint"),
    codeTitle: byId("code-title"),
    codeAction: byId("code-action"),
    manualCode: byId("manual-code"),
    detailDownloadWrap: byId("detail-download-wrap"),
    detailDownload: byId("detail-download"),
    eventList: byId("event-list"),
    activityCount: byId("activity-count"),
    detailDangerWrap: byId("detail-danger-wrap"),
    revokeButton: byId("revoke-button"),
    confirmDialog: byId("confirm-dialog"),
    confirmSerial: byId("confirm-serial"),
    cancelRevoke: byId("cancel-revoke"),
    confirmRevoke: byId("confirm-revoke"),
    toast: byId("toast"),
  };

  const statusLabels = {
    issued: "Issued",
    expired: "Expired",
    enrolled: "Enrolled",
    revoked: "Revoked",
    pending: "Confirmation pending",
    building: "Building",
    failed: "Needs attention",
    queued: "Queued",
  };
  const serialPattern = /^[A-F0-9]{24}$/;
  const browserIdPattern = /^bi-[A-F0-9]{32}$/;
  const browserCodePattern = /^browser-invite-[a-f0-9]{64}$/;
  let currentState = null;
  let selectedSerial = null;
  let revokeSerial = null;
  let refreshPromise = null;
  let refreshTimer = 0;
  let toastTimer = 0;
  let mintBusy = false;
  let nameBusy = false;
  let revokeBusy = false;
  let browserBusy = false;
  let browserCode = "";

  function makeElement(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function serialIsValid(serial) {
    return typeof serial === "string" && serialPattern.test(serial);
  }

  function serialPath(serial, suffix) {
    if (!serialIsValid(serial)) return null;
    return `./api/serials/${encodeURIComponent(serial)}/${suffix}`;
  }

  function formatSerial(serial) {
    if (serialIsValid(serial)) return serial.match(/.{1,6}/g).join(" ");
    return typeof serial === "string" && serial ? serial : "Serial unavailable";
  }

  function safeName(value) {
    return typeof value === "string" ? value : "";
  }

  function itemName(item) {
    const name = safeName(item.name).trim();
    return name || "Unnamed reader";
  }

  function initials(name) {
    const first = Array.from(safeName(name).trim())[0];
    return first || "•";
  }

  function countLabel(count, singular, plural = `${singular}s`) {
    return `${count} ${count === 1 ? singular : plural}`;
  }

  function timestamp(value, withTime = false) {
    const seconds = Number(value);
    if (!Number.isFinite(seconds)) return "Date unavailable";
    const date = new Date(seconds * 1000);
    if (Number.isNaN(date.getTime())) return "Date unavailable";
    const options = withTime
      ? { dateStyle: "medium", timeStyle: "short" }
      : { dateStyle: "medium" };
    try {
      return new Intl.DateTimeFormat(undefined, options).format(date);
    } catch {
      return date.toLocaleDateString();
    }
  }

  function formatBytes(value) {
    if (value === null || value === undefined || !Number.isFinite(Number(value))) return "Not available";
    const bytes = Math.max(0, Number(value));
    if (bytes < 1024) return `${Math.round(bytes)} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }

  function setToast(message, kind = "success") {
    window.clearTimeout(toastTimer);
    elements.toast.textContent = message;
    elements.toast.dataset.kind = kind;
    elements.toast.hidden = false;
    toastTimer = window.setTimeout(() => {
      elements.toast.hidden = true;
    }, 4600);
  }

  async function requestJson(path, options = {}) {
    const response = await fetch(path, {
      cache: "no-store",
      ...options,
    });
    let payload;
    try {
      payload = await response.json();
    } catch {
      payload = null;
    }

    if (!response.ok || (payload && typeof payload.error === "string")) {
      const message = payload && typeof payload.error === "string"
        ? payload.error
        : `The request could not be completed (${response.status}).`;
      throw new Error(message);
    }
    if (payload && payload.ok === false) {
      throw new Error(typeof payload.error === "string" ? payload.error : "The request could not be completed.");
    }
    return payload;
  }

  async function postJson(path, body) {
    if (!currentState || typeof currentState.csrf !== "string") {
      throw new Error("The console security token is not ready. Refresh and try again.");
    }
    return requestJson(path, {
      method: "POST",
      headers: {
        Accept: "application/json",
        "Content-Type": "application/json",
        "X-Reader-CSRF": currentState.csrf,
      },
      body: JSON.stringify(body),
    });
  }

  function displayHealth(health) {
    const label = typeof health === "string" && health.trim() ? health.trim() : "Health unknown";
    elements.healthText.textContent = label;
    const normalized = label.toLowerCase();
    if (/^(healthy|ready|operational|available|ok)$/.test(normalized)) {
      elements.healthIndicator.dataset.state = "healthy";
    } else if (/error|failed|unavailable|offline|down/.test(normalized)) {
      elements.healthIndicator.dataset.state = "offline";
    } else {
      elements.healthIndicator.dataset.state = "warning";
    }
  }

  function setConnectionError(error) {
    elements.healthIndicator.dataset.state = "offline";
    elements.healthText.textContent = "Connection interrupted";
    elements.modePill.dataset.mode = "unknown";
    if (!currentState) {
      elements.modePill.textContent = "Disconnected";
      elements.statTotal.textContent = "—";
      elements.statEnrolled.textContent = "—";
      elements.statReady.textContent = "—";
      elements.navCount.textContent = "—";
      elements.mintHint.textContent = "Waiting for the operator console to respond.";
      elements.mintButton.disabled = true;
      elements.emptyState.hidden = true;
      elements.listStatus.textContent = `Could not load invitations. ${error.message}`;
      elements.listStatus.hidden = false;
      return;
    }
    elements.listStatus.textContent = `Could not refresh invitations. Showing the last known records. ${error.message}`;
    elements.listStatus.hidden = false;
  }

  function sortedItems() {
    if (!currentState || !Array.isArray(currentState.items)) return [];
    return currentState.items.slice().sort((a, b) => {
      const timeA = Number(a && a.created_at) || 0;
      const timeB = Number(b && b.created_at) || 0;
      return timeB - timeA;
    });
  }

  function getSelectedItem() {
    if (!currentState || !Array.isArray(currentState.items) || !selectedSerial) return null;
    return currentState.items.find((item) => item && item.serial === selectedSerial) || null;
  }

  function statusInfo(status) {
    const key = Object.prototype.hasOwnProperty.call(statusLabels, status) ? status : "unknown";
    return { key, label: statusLabels[key] || "Unknown status" };
  }

  function createStatusBadge(status, extraClass = "") {
    const info = statusInfo(status);
    const badge = makeElement("span", `status-badge${extraClass ? ` ${extraClass}` : ""}`);
    badge.dataset.status = info.key;
    badge.append(makeElement("span", "status-dot"));
    badge.lastElementChild.setAttribute("aria-hidden", "true");
    badge.append(document.createTextNode(info.label));
    return badge;
  }

  function makeDownloadIcon() {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("viewBox", "0 0 20 20");
    svg.setAttribute("fill", "none");
    svg.setAttribute("aria-hidden", "true");
    const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
    path.setAttribute("d", "M10 3.5v9m0 0 3.3-3.3M10 12.5 6.7 9.2M4 15v1.5h12V15");
    path.setAttribute("stroke", "currentColor");
    path.setAttribute("stroke-width", "1.5");
    path.setAttribute("stroke-linecap", "round");
    path.setAttribute("stroke-linejoin", "round");
    svg.append(path);
    return svg;
  }

  function openDetail(serial) {
    if (typeof serial !== "string" || !currentState) return;
    const item = currentState.items.find((candidate) => candidate && candidate.serial === serial);
    if (!item) return;
    selectedSerial = serial;
    renderDetail(false);
    if (!elements.detailDialog.open) elements.detailDialog.showModal();
  }

  function createInviteRow(item) {
    const serial = typeof item.serial === "string" ? item.serial : "";
    const name = safeName(item.name);
    const displayName = itemName(item);
    const row = makeElement("li", "invite-item");
    const openButton = makeElement("button", "invite-open");
    openButton.type = "button";
    openButton.dataset.action = "open-detail";
    openButton.dataset.serial = serial;
    openButton.setAttribute("aria-label", `View details for ${displayName}, serial ${serial || "unavailable"}`);

    const person = makeElement("span", "invite-person");
    const monogram = makeElement("span", "reader-monogram", initials(name));
    monogram.setAttribute("aria-hidden", "true");
    const personCopy = makeElement("span", "person-copy");
    personCopy.append(makeElement("span", "reader-name", displayName));
    personCopy.append(makeElement("span", "serial-code", formatSerial(serial)));
    person.append(monogram, personCopy);

    const statusWrap = makeElement("span", "status-wrap");
    statusWrap.append(createStatusBadge(item.status));

    const created = makeElement("span", "created-copy");
    created.append(makeElement("span", "created-label", "Created"));
    created.append(makeElement("span", "created-date", timestamp(item.created_at)));
    openButton.append(person, statusWrap, created);

    const actions = makeElement("div", "invite-actions");
    const downloadPath = serialPath(serial, "apk");
    if (item.downloadable === true && downloadPath) {
      const download = makeElement("a", "row-download");
      download.href = downloadPath;
      download.setAttribute("aria-label", `Download signed APK for ${displayName}`);
      download.append(makeDownloadIcon(), document.createTextNode("Download"));
      actions.append(download);
    }
    const details = makeElement("button", "row-details", "Details");
    details.type = "button";
    details.dataset.action = "open-detail";
    details.dataset.serial = serial;
    details.setAttribute("aria-label", `Open details for ${displayName}`);
    actions.append(details);

    row.append(openButton, actions);
    return row;
  }

  function filteredItems() {
    const query = elements.inviteSearch.value.trim().toLocaleLowerCase();
    const status = elements.statusFilter.value;
    return sortedItems().filter((item) => {
      if (status !== "all" && item.status !== status) return false;
      if (!query) return true;
      const name = safeName(item.name).toLocaleLowerCase();
      const serial = typeof item.serial === "string" ? item.serial.toLocaleLowerCase() : "";
      return name.includes(query) || serial.includes(query);
    });
  }

  function renderList() {
    elements.inviteList.replaceChildren();
    if (!currentState) {
      elements.emptyState.hidden = true;
      return;
    }

    const items = sortedItems();
    const visible = filteredItems();
    const filterIsActive = elements.inviteSearch.value.trim() !== "" || elements.statusFilter.value !== "all";
    elements.listCaption.textContent = filterIsActive
      ? `${countLabel(visible.length, "pass")} shown from ${countLabel(items.length, "invitation")}.`
      : `${countLabel(items.length, "invitation")} in your private reader room.`;
    elements.emptyState.hidden = visible.length > 0;

    if (visible.length === 0) {
      if (items.length === 0 && !filterIsActive) {
        elements.emptyTitle.textContent = "A fresh page";
        elements.emptyCopy.textContent = "No invitations yet. When you issue a pass, its serial and activity will be kept here.";
        elements.emptyState.querySelector(".text-link").hidden = false;
      } else {
        elements.emptyTitle.textContent = "No passes found";
        elements.emptyCopy.textContent = "Try another name, serial, or status.";
        elements.emptyState.querySelector(".text-link").hidden = true;
      }
      return;
    }

    const fragment = document.createDocumentFragment();
    for (const item of visible) fragment.append(createInviteRow(item));
    elements.inviteList.append(fragment);
  }

  function browserItems() {
    return currentState && Array.isArray(currentState.browser_invites)
      ? currentState.browser_invites.slice()
      : [];
  }

  function browserStatusLabel(status) {
    const labels = {
      issued: "Issued",
      enrolled: "Enrolled",
      expired: "Expired",
      revoked: "Revoked",
      declined: "Declined",
      missing: "Not confirmed",
      unavailable: "Unavailable",
      pending: "Confirmation pending",
    };
    return labels[status] || "Unknown status";
  }

  function browserActionButton(id, action, label, danger = false) {
    const button = makeElement("button", `browser-action-button${danger ? " browser-action-danger" : ""}`, label);
    button.type = "button";
    button.dataset.browserAction = action;
    button.dataset.browserId = id;
    button.disabled = browserBusy;
    button.setAttribute("aria-label", `${label} browser invitation ${id}`);
    return button;
  }

  function renderBrowserInvites() {
    const items = browserItems().filter((item) => item && typeof item === "object");
    elements.browserInviteList.replaceChildren();
    elements.browserIssueButton.disabled = browserBusy || !currentState || currentState.can_issue_browser !== true;
    elements.browserIssueButton.setAttribute("aria-busy", browserBusy ? "true" : "false");
    elements.browserEmpty.hidden = items.length > 0;
    elements.browserCaption.textContent = items.length
      ? `${countLabel(items.length, "browser invitation")} · codes are never included in the list.`
      : "Short lived codes for the Reader web app. Codes are shown only when you create or copy one.";
    if (currentState && currentState.can_issue_browser !== true) {
      elements.browserNote.textContent = "Browser code creation needs a provisioned private control link and available invitation capacity.";
    } else {
      elements.browserNote.textContent = "Browser codes expire after seven days. Revoking an enrolled browser also closes its session.";
    }
    const fragment = document.createDocumentFragment();
    for (const item of items) {
      const id = typeof item.id === "string" && browserIdPattern.test(item.id) ? item.id : "";
      if (!id) continue;
      const row = makeElement("li", "browser-invite-item");
      const summary = makeElement("div", "browser-invite-summary");
      summary.append(makeElement("span", "browser-invite-id", id));
      const status = makeElement("span", `browser-status browser-status-${String(item.status || "unknown")}`,
        item.pending ? browserStatusLabel("pending") : browserStatusLabel(item.status));
      summary.append(status);
      const dates = makeElement("div", "browser-invite-dates");
      dates.append(makeElement("span", "browser-date", `Created ${timestamp(item.created_at)}`));
      dates.append(makeElement("span", "browser-date", `Expires ${timestamp(item.expires_at)}`));
      const actions = makeElement("div", "browser-invite-actions");
      if (item.pending === true) actions.append(browserActionButton(id, "retry", "Retry"));
      else if (item.copyable === true) actions.append(browserActionButton(id, "copy", "Copy code"));
      if (item.revocable === true) actions.append(browserActionButton(id, "revoke", "Revoke", true));
      if (actions.childElementCount === 0) actions.append(makeElement("span", "browser-no-actions", "No actions available"));
      row.append(summary, dates, actions);
      fragment.append(row);
    }
    elements.browserInviteList.append(fragment);
  }

  function renderOverview() {
    const items = sortedItems();
    const enrolled = items.filter((item) => item.status === "enrolled").length;
    const ready = items.filter((item) => item.downloadable === true || item.copyable === true).length;
    elements.statTotal.textContent = String(items.length);
    elements.statEnrolled.textContent = String(enrolled);
    elements.statReady.textContent = String(ready);
    elements.navCount.textContent = String(items.length);
  }

  function updateMintForm() {
    const nameLength = elements.mintName.value.length;
    elements.mintCount.textContent = `${nameLength} / 80`;
    const enabled = Boolean(
      currentState &&
      typeof currentState.csrf === "string" &&
      currentState.can_mint === true &&
      !mintBusy,
    );
    elements.mintButton.disabled = !enabled;
    if (mintBusy) {
      elements.mintHint.textContent = "Registering this invitation with the broker…";
    } else if (!currentState) {
      elements.mintHint.textContent = "Waiting for the operator console to respond.";
    } else if (currentState.can_mint === true && currentState.tor_publication_confirmed === false) {
      elements.mintHint.textContent = "You can create a code now. First connections may take longer until Tor publishes the latest access list.";
    } else if (currentState.can_mint === true) {
      elements.mintHint.textContent = "Copy the code from the invitation details.";
    } else {
      elements.mintHint.textContent = "Check service health and resolve any pending invitations.";
    }
  }

  function renderEnvironment() {
    if (!currentState) return;
    const mode = currentState.mode;
    if (mode === "lab") {
      elements.modePill.textContent = "Lab · test only";
      elements.modePill.dataset.mode = "lab";
      elements.labBanner.hidden = false;
    } else if (mode === "live") {
      elements.modePill.textContent = "Live access";
      elements.modePill.dataset.mode = "live";
      elements.labBanner.hidden = true;
    } else {
      elements.modePill.textContent = "Environment unknown";
      elements.modePill.dataset.mode = "unknown";
      elements.labBanner.hidden = true;
    }
    displayHealth(currentState.health);
  }

  function renderEvents(item) {
    elements.eventList.replaceChildren();
    const events = Array.isArray(item.events)
      ? item.events.filter((event) => event && typeof event === "object").slice().sort((a, b) => (Number(b.at) || 0) - (Number(a.at) || 0))
      : [];
    elements.activityCount.textContent = countLabel(events.length, "event");
    if (events.length === 0) {
      elements.eventList.append(makeElement("li", "no-events", "No activity has been recorded yet."));
      return;
    }

    const fragment = document.createDocumentFragment();
    for (const event of events) {
      const entry = makeElement("li", "event-item");
      const marker = makeElement("span", "event-marker");
      marker.setAttribute("aria-hidden", "true");
      const action = makeElement(
        "span",
        "event-action",
        typeof event.action === "string" && event.action ? event.action : "Activity recorded",
      );
      const time = makeElement("time", "event-time", timestamp(event.at, true));
      const eventDate = new Date(Number(event.at) * 1000);
      if (Number.isFinite(Number(event.at)) && !Number.isNaN(eventDate.getTime())) {
        time.dateTime = eventDate.toISOString();
      }
      entry.append(marker, action, time);
      fragment.append(entry);
    }
    elements.eventList.append(fragment);
  }

  function renderDetail(preserveName = true) {
    const item = getSelectedItem();
    if (!item) {
      if (elements.detailDialog.open) elements.detailDialog.close();
      selectedSerial = null;
      return;
    }
    const draft = preserveName ? elements.detailName.value : safeName(item.name);
    const name = safeName(item.name);
    const serial = typeof item.serial === "string" ? item.serial : "";
    const displayName = itemName(item);
    const info = statusInfo(item.status);

    elements.detailSerial.textContent = formatSerial(serial);
    elements.detailMonogram.textContent = initials(name);
    elements.detailTitle.textContent = displayName;
    elements.detailStatus.replaceWith(createStatusBadge(item.status, "detail-status"));
    elements.detailStatus = byId("detail-status");
    elements.detailName.value = draft;
    elements.detailNameCount.textContent = `${elements.detailName.value.length} / 80`;
    elements.detailCreated.textContent = timestamp(item.created_at, true);
    elements.detailSize.textContent = formatBytes(item.size);
    elements.detailSha.textContent = typeof item.sha256 === "string" && item.sha256 ? item.sha256 : "Not available";

    const downloadPath = serialPath(serial, "apk");
    elements.detailDownloadWrap.hidden = !(item.downloadable === true && downloadPath);
    if (downloadPath) elements.detailDownload.href = downloadPath;
    elements.detailDownload.setAttribute("aria-label", `Download signed APK for ${displayName}`);

    const pending = Boolean(item.pending);
    const codeVisible = pending || item.copyable === true;
    elements.detailSha.parentElement.hidden = !item.sha256;
    elements.detailSize.parentElement.hidden = !item.size;
    elements.codePanel.hidden = !codeVisible;
    if (!codeVisible || selectedSerial !== elements.manualCode.dataset.serial) clearCode();
    elements.codeTitle.textContent = pending ? "Confirmation pending" : "One-time invitation";
    elements.codeHint.textContent = pending
      ? (item.pending === "Revoke" ? "Check whether the hub has removed this device." : "Retry the original request without creating a second code.")
      : "Send the code privately. A new reader may need to wait a minute or two for Tor. If it times out, retry with the same code.";
    elements.codeAction.textContent = pending ? "Check again" : "Copy code";
    const canRevoke = !pending && info.key !== "revoked" && Boolean(serialPath(serial, "revoke"));
    elements.detailDangerWrap.hidden = !canRevoke;
    elements.revokeButton.disabled = revokeBusy || !canRevoke;
    renderEvents(item);
  }

  function renderAll() {
    renderEnvironment();
    renderOverview();
    updateMintForm();
    renderList();
    renderBrowserInvites();
    if (selectedSerial && elements.detailDialog.open) renderDetail(true);
  }

  function scheduleRefresh(delay) {
    window.clearTimeout(refreshTimer);
    const wait = document.hidden ? Math.max(delay, 12000) : delay;
    refreshTimer = window.setTimeout(() => {
      if (document.hidden) {
        scheduleRefresh(12000);
      } else {
        refreshState();
      }
    }, wait);
  }

  async function refreshState(options = {}) {
    if (refreshPromise) return refreshPromise;
    elements.refreshButton.setAttribute("aria-busy", "true");
    refreshPromise = (async () => {
      try {
        const payload = await requestJson("./api/state", { headers: { Accept: "application/json" } });
        if (!payload || typeof payload !== "object" || !Array.isArray(payload.items)) {
          throw new Error("The invitation list could not be read.");
        }
        if (!Array.isArray(payload.browser_invites)) payload.browser_invites = [];
        currentState = payload;
        elements.listStatus.hidden = true;
        renderAll();
        if (options.manual) setToast("Invitation list refreshed.");
        return payload;
      } catch (error) {
        setConnectionError(error instanceof Error ? error : new Error("Connection unavailable."));
        return null;
      } finally {
        elements.refreshButton.removeAttribute("aria-busy");
      }
    })();

    try {
      return await refreshPromise;
    } finally {
      refreshPromise = null;
      const hasWork = currentState && currentState.items.some((item) => item && (item.status === "queued" || item.status === "building"));
      scheduleRefresh(currentState ? (hasWork ? 2800 : 15000) : 6000);
    }
  }

  function clearBrowserCode() {
    browserCode = "";
    elements.browserCodeValue.value = "";
  }

  function showBrowserCode(code) {
    if (typeof code !== "string" || !browserCodePattern.test(code)) {
      throw new Error("The browser code response was invalid.");
    }
    if (elements.browserCodeDialog.open) elements.browserCodeDialog.close();
    browserCode = code;
    elements.browserCodeValue.value = code;
    elements.browserCodeDialog.showModal();
    elements.browserCodeValue.focus();
    elements.browserCodeValue.select();
  }

  async function copyBrowserCode() {
    if (!browserCode) return;
    try {
      await navigator.clipboard.writeText(browserCode);
      setToast("Browser code copied. Share it privately.");
    } catch {
      elements.browserCodeValue.focus();
      elements.browserCodeValue.select();
      setToast("Select the displayed code and copy it.", "error");
    }
  }

  async function issueBrowserInvite() {
    if (browserBusy || !currentState || currentState.can_issue_browser !== true) return;
    browserBusy = true;
    renderBrowserInvites();
    try {
      const result = await postJson("./api/browser-invites", {});
      if (result && typeof result.code === "string") showBrowserCode(result.code);
      await refreshState();
      if (!result || result.status !== "issued") setToast("The guest did not issue a shareable browser code.", "error");
    } catch (error) {
      await refreshState();
      setToast(error instanceof Error ? error.message : "The browser code could not be created.", "error");
    } finally {
      browserBusy = false;
      renderBrowserInvites();
    }
  }

  async function runBrowserAction(id, action) {
    if (browserBusy || !browserIdPattern.test(id) || !["copy", "retry", "revoke"].includes(action)) return;
    if (action === "revoke" && !window.confirm("Revoke this browser invitation? This also ends the browser session if it has already enrolled.")) return;
    browserBusy = true;
    renderBrowserInvites();
    try {
      const result = await postJson(`./api/browser-invites/${encodeURIComponent(id)}/${action}`, {});
      if (result && typeof result.code === "string") showBrowserCode(result.code);
      await refreshState();
      if (action === "revoke") setToast("Browser access revoked.");
      else if (result && result.status === "issued") setToast(action === "retry" ? "The original browser code is ready." : "Browser code retrieved.");
      else setToast("Browser invitation status updated.");
    } catch (error) {
      await refreshState();
      setToast(error instanceof Error ? error.message : "The browser invitation could not be updated.", "error");
    } finally {
      browserBusy = false;
      renderBrowserInvites();
    }
  }

  async function onMint(event) {
    event.preventDefault();
    if (!currentState || currentState.can_mint !== true || mintBusy) return;
    const name = elements.mintName.value.trim();
    if (name.length > 80) {
      setToast("Names can be up to 80 characters.", "error");
      return;
    }

    mintBusy = true;
    updateMintForm();
    try {
      const issued = await postJson("./api/mint", name ? { name } : {});
      elements.mintName.value = "";
      updateMintForm();
      await refreshState();
      if (issued && serialIsValid(issued.serial)) openDetail(issued.serial);
    } catch (error) {
      await refreshState();
      setToast(error instanceof Error ? error.message : "Check the invitation status before retrying.", "error");
    } finally {
      mintBusy = false;
      updateMintForm();
    }
  }

  async function onSaveName(event) {
    event.preventDefault();
    const item = getSelectedItem();
    if (!item || nameBusy) return;
    const serial = typeof item.serial === "string" ? item.serial : "";
    const path = serialPath(serial, "name");
    if (!path) {
      setToast("This invitation has an invalid serial and cannot be changed.", "error");
      return;
    }
    const name = elements.detailName.value.trim();
    if (name.length > 80) {
      setToast("Names can be up to 80 characters.", "error");
      return;
    }
    if (name === safeName(item.name).trim()) {
      elements.editHint.textContent = "This name is already saved.";
      return;
    }

    nameBusy = true;
    elements.saveNameButton.disabled = true;
    elements.editHint.textContent = "Saving this name.";
    try {
      await postJson(path, { name });
      elements.editHint.textContent = "Name saved.";
      await refreshState();
      setToast("Invitation name updated.");
    } catch (error) {
      elements.editHint.textContent = "The name could not be saved.";
      setToast(error instanceof Error ? error.message : "The name could not be saved.", "error");
    } finally {
      nameBusy = false;
      elements.saveNameButton.disabled = false;
      renderDetail(true);
    }
  }

  function beginRevoke() {
    const item = getSelectedItem();
    if (!item || item.status === "revoked") return;
    const serial = typeof item.serial === "string" ? item.serial : "";
    if (!serialPath(serial, "revoke")) {
      setToast("This invitation has an invalid serial and cannot be revoked.", "error");
      return;
    }
    revokeSerial = serial;
    elements.confirmSerial.textContent = formatSerial(serial);
    elements.confirmRevoke.disabled = false;
    if (!elements.confirmDialog.open) elements.confirmDialog.showModal();
  }

  async function confirmRevoke() {
    if (!revokeSerial || revokeBusy) return;
    const path = serialPath(revokeSerial, "revoke");
    if (!path) return;
    revokeBusy = true;
    elements.confirmRevoke.disabled = true;
    elements.cancelRevoke.disabled = true;
    elements.confirmRevoke.textContent = "Revoking pass";
    renderDetail(true);
    try {
      const result = await postJson(path, {});
      elements.confirmDialog.close();
      await refreshState();
      setToast(result.pending ? "Revocation is waiting for hub confirmation." : "Invitation revoked.");
    } catch (error) {
      setToast(error instanceof Error ? error.message : "The invitation could not be revoked.", "error");
    } finally {
      revokeBusy = false;
      revokeSerial = null;
      elements.confirmRevoke.disabled = false;
      elements.cancelRevoke.disabled = false;
      elements.confirmRevoke.textContent = "Revoke permanently";
      renderDetail(true);
    }
  }

  function clearCode() {
    elements.manualCode.value = "";
    elements.manualCode.hidden = true;
    delete elements.manualCode.dataset.serial;
  }

  elements.detailDialog.addEventListener("close", clearCode);
  document.addEventListener("visibilitychange", () => { if (document.hidden) clearCode(); });
  elements.browserCodeDialog.addEventListener("close", clearBrowserCode);
  elements.browserCodeClose.addEventListener("click", () => elements.browserCodeDialog.close());
  elements.browserCodeDone.addEventListener("click", () => elements.browserCodeDialog.close());
  elements.browserCodeCopy.addEventListener("click", copyBrowserCode);
  elements.browserIssueButton.addEventListener("click", issueBrowserInvite);
  elements.browserInviteList.addEventListener("click", (event) => {
    const button = event.target.closest("[data-browser-action][data-browser-id]");
    if (button) runBrowserAction(button.dataset.browserId || "", button.dataset.browserAction || "");
  });
  document.addEventListener("visibilitychange", () => {
    if (document.hidden && elements.browserCodeDialog.open) elements.browserCodeDialog.close();
  });
  elements.codeAction.addEventListener("click", async () => {
    const item = getSelectedItem();
    if (!item || (!item.pending && !item.copyable)) return;
    const serial = item.serial;
    const path = serialPath(serial, item.pending ? "retry" : "copy");
    if (!path) return;
    elements.codeAction.disabled = true;
    clearCode();
    try {
      const result = await postJson(path, {});
      if (!elements.detailDialog.open || selectedSerial !== serial || document.hidden) return;
      if (result && typeof result.code === "string" && result.code.startsWith("private-reader:4:invite:")) {
        try {
          await navigator.clipboard.writeText(result.code);
          elements.codeHint.textContent = "Code copied. Share it privately with this reader.";
        } catch {
          if (document.hidden || selectedSerial !== serial || !elements.detailDialog.open) return;
          elements.manualCode.value = result.code;
          elements.manualCode.dataset.serial = serial;
          elements.manualCode.hidden = false;
          elements.manualCode.select();
          elements.codeHint.textContent = "Copy the selected code. Close this window to hide it.";
        }
      } else {
        await refreshState();
      }
    } catch {
      elements.codeHint.textContent = "Couldn’t confirm this invitation. Refresh and try again.";
    } finally {
      elements.codeAction.disabled = false;
    }
  });

  elements.mintForm.addEventListener("submit", onMint);
  elements.mintName.addEventListener("input", updateMintForm);
  elements.inviteSearch.addEventListener("input", renderList);
  elements.statusFilter.addEventListener("change", renderList);
  elements.refreshButton.addEventListener("click", () => refreshState({ manual: true }));
  elements.inviteList.addEventListener("click", (event) => {
    const button = event.target.closest('[data-action="open-detail"]');
    if (button) openDetail(button.dataset.serial || "");
  });
  elements.detailClose.addEventListener("click", () => elements.detailDialog.close());
  elements.detailName.addEventListener("input", () => {
    elements.detailNameCount.textContent = `${elements.detailName.value.length} / 80`;
    elements.editHint.textContent = "A name is only a label for this invitation.";
  });
  elements.detailNameForm.addEventListener("submit", onSaveName);
  elements.revokeButton.addEventListener("click", beginRevoke);
  elements.cancelRevoke.addEventListener("click", () => elements.confirmDialog.close());
  elements.confirmRevoke.addEventListener("click", confirmRevoke);
  elements.confirmDialog.addEventListener("close", () => {
    if (!revokeBusy) revokeSerial = null;
  });
  elements.detailDialog.addEventListener("close", () => {
    if (elements.confirmDialog.open) elements.confirmDialog.close();
    selectedSerial = null;
  });
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) {
      window.clearTimeout(refreshTimer);
      refreshState();
    }
  });

  updateMintForm();
  refreshState();
})();
