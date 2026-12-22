/**
 * WebSocket Client & Momentary Pushbutton Heartbeat Manager.
 *
 * - Automatically connects & reconnects to /ws.
 * - Detects both WebSocket drops and backend PLC driver faults immediately.
 * - Sends 150ms heartbeats while any MOMENTARY pushbutton is held so the
 *   backend watchdog (>400ms) never leaves a PLC bit stuck ON.
 */

export class HMIWebSocketClient {
  constructor({
    onWelcome,
    onStateUpdate,
    onNavigate,
    onWatchdogRelease,
    onDisconnectChange,
    onLogsData,
    onToast,
    onProjectReload,
  }) {
    this.onWelcome = onWelcome;
    this.onStateUpdate = onStateUpdate;
    this.onNavigate = onNavigate;
    this.onWatchdogRelease = onWatchdogRelease;
    this.onDisconnectChange = onDisconnectChange;
    this.onLogsData = onLogsData;
    this.onToast = onToast;
    this.onProjectReload = onProjectReload;

    this.ws = null;
    this.wsConnected = false;
    this.plcConnected = false;
    this.reloadingProject = false;
    this.reconnectAttempts = 0;
    this.reconnectTimer = null;
    this.staleCheckTimer = null;
    this.pingTimer = null;
    this.lastServerMessageAt = 0;
    this.serverStale = false;

    // Active momentary holds: templateId -> { address, timerId }
    this.activeHolds = new Map();
    this.heartbeatIntervalMs = 150;
    this.pingIntervalMs = 1500;
    this.staleTimeoutMs = 10000;
  }

  connect() {
    if (this.ws && (this.ws.readyState === WebSocket.OPEN || this.ws.readyState === WebSocket.CONNECTING)) {
      return;
    }

    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    const url = `${proto}//${window.location.host}/ws`;

    try {
      this.ws = new WebSocket(url);
    } catch (err) {
      this._handleWsDrop(`WebSocket init failed: ${err.message}`);
      return;
    }

    this.ws.addEventListener("open", () => {
      this.wsConnected = true;
      this.serverStale = false;
      this.reconnectAttempts = 0;
      this.lastServerMessageAt = Date.now();
      this._startStaleMonitor();
    });

    this.ws.addEventListener("message", (event) => {
      this.lastServerMessageAt = Date.now();
      let msg;
      try {
        msg = JSON.parse(event.data);
      } catch {
        return;
      }
      this._dispatch(msg);
    });

    this.ws.addEventListener("close", (event) => {
      const reason = event.reason || `WebSocket closed (code ${event.code})`;
      this._handleWsDrop(reason);
    });

    this.ws.addEventListener("error", () => {
      this._handleWsDrop("WebSocket transport error");
    });
  }

  _dispatch(msg) {
    switch (msg.type) {
      case "welcome":
        this.serverStale = false;
        this.reloadingProject = false;
        if (this.onWelcome) this.onWelcome(msg);
        break;

      case "pong":
        if (this.serverStale) {
          this.serverStale = false;
          if (this.onDisconnectChange && this.wsConnected && this.plcConnected) {
            this.onDisconnectChange({
              disconnected: false,
              source: "ok",
              reason: "OK",
              attempts: 0,
            });
          }
        }
        break;

      case "state_update":
        this.serverStale = false;
        this.plcConnected = Boolean(msg.comms && msg.comms.connected);
        if (this.onDisconnectChange) {
          this.onDisconnectChange({
            disconnected: !this.wsConnected || !this.plcConnected,
            source: !this.plcConnected ? "plc" : "ok",
            reason: this.plcConnected ? "OK" : (msg.comms?.reason || "PLC communication lost"),
            attempts: this.reconnectAttempts,
          });
        }
        if (this.onStateUpdate) this.onStateUpdate(msg);
        break;

      case "navigate":
        if (this.onNavigate) this.onNavigate(msg.page_id);
        break;

      case "watchdog_release":
        // Server watchdog released a held momentary bit
        for (const [tplId, hold] of this.activeHolds.entries()) {
          if (hold.address.toUpperCase() === String(msg.address || "").toUpperCase()) {
            clearInterval(hold.timerId);
            this.activeHolds.delete(tplId);
          }
        }
        if (this.onWatchdogRelease) this.onWatchdogRelease(msg);
        break;

      case "logs_data":
        if (this.onLogsData) this.onLogsData(msg);
        break;

      case "action_ack":
        if (!msg.ok && msg.error && this.onToast) {
          this.onToast(`Write failed (${msg.address || msg.action}): ${msg.error}`, "warn");
        }
        break;

      case "project_reload":
        if (this.onProjectReload) this.onProjectReload();
        this.reconnectSeamless();
        break;

      case "reload":
        window.location.reload();
        break;

      default:
        break;
    }
  }

  reconnectSeamless() {
    this.reloadingProject = true;
    this.reconnectAttempts = 0;
    this.releaseAllMomentaryLocalOnly();
    this._stopStaleMonitor();
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    const oldWs = this.ws;
    this.ws = null;
    this.wsConnected = false;
    if (oldWs) {
      try {
        oldWs.close();
      } catch {
        // ignore close error
      }
    }
    this.connect();
  }

  _handleWsDrop(reason) {
    this.wsConnected = false;
    this.plcConnected = false;
    this.serverStale = false;
    this.releaseAllMomentaryLocalOnly();
    this._stopStaleMonitor();

    if (this.reloadingProject && this.reconnectAttempts <= 2) {
      this._scheduleReconnect(50);
      return;
    }
    this.reloadingProject = false;

    if (this.onDisconnectChange) {
      this.onDisconnectChange({
        disconnected: true,
        source: "server",
        reason,
        attempts: this.reconnectAttempts + 1,
      });
    }

    this._scheduleReconnect();
  }

  _scheduleReconnect(overrideDelayMs = null) {
    if (this.reconnectTimer) return;
    this.reconnectAttempts += 1;
    const delay =
      overrideDelayMs !== null
        ? overrideDelayMs
        : Math.min(4000, 600 + this.reconnectAttempts * 400);
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      this.connect();
    }, delay);
  }

  _startStaleMonitor() {
    this._stopStaleMonitor();
    this.pingTimer = setInterval(() => {
      if (!this.wsConnected) return;
      this.send({ type: "ping" });
    }, this.pingIntervalMs);
    this.staleCheckTimer = setInterval(() => {
      if (!this.wsConnected) return;
      const age = Date.now() - this.lastServerMessageAt;
      if (age > this.staleTimeoutMs) {
        this.serverStale = true;
        if (this.onDisconnectChange) {
          this.onDisconnectChange({
            disconnected: true,
            source: "server",
            reason: `Server heartbeat stalled (${age}ms since last update)`,
            attempts: this.reconnectAttempts,
          });
        }
      }
    }, 500);
  }

  _stopStaleMonitor() {
    if (this.pingTimer) {
      clearInterval(this.pingTimer);
      this.pingTimer = null;
    }
    if (this.staleCheckTimer) {
      clearInterval(this.staleCheckTimer);
      this.staleCheckTimer = null;
    }
  }

  send(payload) {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify(payload));
      return true;
    }
    return false;
  }

  subscribePage(pageId) {
    this.releaseAllMomentary();
    this.send({ type: "subscribe_page", page_id: pageId });
  }

  sendDiscreteAction(templateId, action) {
    if (!this.wsConnected || !this.plcConnected) {
      // Allow local page navigation only when connected to server
      if (action?.type === "GOTO_PAGE" && this.wsConnected) {
        this.send({ type: "action", template_id: templateId });
      }
      return;
    }
    this.send({ type: "action", template_id: templateId });
  }

  acknowledgeAlarm(alarmId = null) {
    this.send({ type: "ack_alarm", alarm_id: alarmId });
  }

  startMomentary(templateId, address) {
    if (!this.wsConnected || !this.plcConnected) return false;
    if (this.activeHolds.has(templateId)) return true;

    const ok = this.send({
      type: "momentary_press",
      template_id: templateId,
      address,
    });
    if (!ok) return false;

    const timerId = setInterval(() => {
      if (!this.wsConnected || !this.plcConnected) {
        this.stopMomentary(templateId);
        return;
      }
      this.send({
        type: "momentary_heartbeat",
        template_id: templateId,
        address,
      });
    }, this.heartbeatIntervalMs);

    this.activeHolds.set(templateId, { address, timerId });
    return true;
  }

  stopMomentary(templateId) {
    const hold = this.activeHolds.get(templateId);
    if (!hold) return;
    clearInterval(hold.timerId);
    this.activeHolds.delete(templateId);
    this.send({
      type: "momentary_release",
      template_id: templateId,
      address: hold.address,
    });
  }

  releaseAllMomentary() {
    for (const templateId of Array.from(this.activeHolds.keys())) {
      this.stopMomentary(templateId);
    }
  }

  releaseAllMomentaryLocalOnly() {
    for (const hold of this.activeHolds.values()) {
      clearInterval(hold.timerId);
    }
    this.activeHolds.clear();
  }
}
