pragma Singleton

import QtQuick
import Quickshell
import Quickshell.Io

Singleton {
    id: root

    property string status: "starting"
    property string router: "AGY"
    property string micMode: "vad"
    property bool muted: false
    property bool pttActive: false
    property bool duplex: true
    property real rms: 0.0
    property string activeSessionId: ""
    property string sessionTitle: "Antigravity Voice"
    property var availableSessions: []
    property string modelId: ""
    property string modelLabel: "agy acp"
    property string thinkingId: ""
    property string thinkingLabel: ""
    property var availableModels: []
    property var availableThinking: []
    property int tokensUsed: 0
    property int tokensLimit: 0
    property string activeTool: ""
    property string notice: "Starting local voice engine…"

    property string captionRole: ""
    property string captionText: ""
    property bool captionStreaming: false

    property bool drawerOpen: Quickshell.env("AGY_VOICE_START_EXPANDED") === "1"
    property bool typingFocused: false

    property string pickerMode: ""
    property string pickerFilter: ""
    property int pickerSelected: 0

    property bool sessionPickerOpen: false
    property string sessionFilter: ""
    property int sessionSelected: 0

    property bool modalActive: false
    property string modalTitle: ""
    property string modalKind: ""
    property string modalDetail: ""
    property var modalOptions: []
    property int modalSelected: 0

    property bool quitting: false

    readonly property bool focusNeeded: modalActive || pickerMode.length > 0 || sessionPickerOpen || (drawerOpen && typingFocused)
    readonly property bool busyOrSpeaking: status === "thinking" || status === "speaking" || status === "recording_ptt"
    readonly property bool hasThinkingOptions: availableThinking && availableThinking.length > 0
    readonly property bool activeSessionFavorited: {
        if (!activeSessionId || !availableSessions) return false
        for (let i = 0; i < availableSessions.length; i++) {
            if (availableSessions[i].id === activeSessionId)
                return !!availableSessions[i].favorite
        }
        return false
    }
    readonly property string compactSessionLabel: {
        if (!sessionTitle || sessionTitle === "Antigravity Voice" || sessionTitle === "New voice session" || sessionTitle === "New Pi voice session")
            return "Resume"
        return sessionTitle
    }

    readonly property string statusLabel: {
        switch (status) {
        case "starting": return "STARTING"
        case "listening": return "LISTENING"
        case "hearing_speech": return "SPEECH"
        case "recording_ptt": return "PTT REC"
        case "transcribing": return "STT"
        case "thinking": return "THINKING"
        case "speaking": return "SPEAKING"
        case "error": return "ERROR"
        case "muted": return "MUTED"
        default: return status.toUpperCase()
        }
    }

    readonly property string modeBadge: {
        if (micMode === "ptt") return "PTT"
        return duplex ? "VAD+DUPLEX" : "VAD"
    }

    readonly property string thinkingBadge: {
        switch (thinkingId) {
        case "off": return "OFF"
        case "minimal": return "MIN"
        case "low": return "LOW"
        case "medium": return "MED"
        case "high": return "HIGH"
        case "xhigh": return "XHIGH"
        case "max": return "MAX"
        default:
            if (thinkingLabel.length > 0)
                return thinkingLabel.toUpperCase()
            return "—"
        }
    }

    readonly property string tokenBadge: {
        if (tokensLimit <= 0) return ""
        return Math.round(tokensUsed / 1000) + "k / " + Math.round(tokensLimit / 1000) + "k"
    }

    readonly property var pickerFilteredOptions: {
        const list = pickerMode === "model"
            ? (availableModels || [])
            : (pickerMode === "thinking" ? (availableThinking || []) : [])
        if (pickerMode !== "model" || pickerFilter.trim().length === 0)
            return list
        const needle = pickerFilter.trim().toLowerCase()
        return list.filter(item => {
            const lbl = (item.label || "").toLowerCase()
            const id = (item.id || "").toLowerCase()
            const grp = (item.group || "").toLowerCase()
            return lbl.indexOf(needle) >= 0 || id.indexOf(needle) >= 0 || grp.indexOf(needle) >= 0
        })
    }

    readonly property var sessionPickerItems: {
        const all = availableSessions || []
        const needle = sessionFilter.trim().toLowerCase()
        const out = []

        if (needle.length === 0) {
            out.push({
                kind: "new",
                id: "__new__",
                title: "+ New Voice Session",
                cwd: "",
                updated_at: "",
                favorite: false,
                sectionHeader: ""
            })

            const favs = all.filter(s => !!s.favorite)
            for (let i = 0; i < favs.length; i++) {
                const s = favs[i]
                out.push({
                    kind: "session",
                    id: s.id,
                    title: s.title,
                    cwd: s.cwd || "",
                    updated_at: s.updated_at || "",
                    favorite: true,
                    sectionHeader: i === 0 ? "★ FAVORITES" : ""
                })
            }

            const recents = all
                .filter(s => !s.favorite && (!s.is_automated || s.id === activeSessionId))
                .slice(0, 5)
            for (let i = 0; i < recents.length; i++) {
                const s = recents[i]
                out.push({
                    kind: "session",
                    id: s.id,
                    title: s.title,
                    cwd: s.cwd || "",
                    updated_at: s.updated_at || "",
                    favorite: false,
                    sectionHeader: i === 0 ? "RECENT (LAST 5)" : ""
                })
            }
            return out
        }

        if ("new voice session".indexOf(needle) >= 0) {
            out.push({
                kind: "new",
                id: "__new__",
                title: "+ New Voice Session",
                cwd: "",
                updated_at: "",
                favorite: false,
                sectionHeader: ""
            })
        }

        const matched = all.filter(s => {
            const t = (s.title || "").toLowerCase()
            const c = (s.cwd || "").toLowerCase()
            return t.indexOf(needle) >= 0 || c.indexOf(needle) >= 0
        })
        matched.sort((a, b) => {
            if (!!a.favorite !== !!b.favorite)
                return a.favorite ? -1 : 1
            return (b.updated_at || "").localeCompare(a.updated_at || "")
        })
        const capped = matched.slice(0, 15)
        for (let i = 0; i < capped.length; i++) {
            const s = capped[i]
            out.push({
                kind: "session",
                id: s.id,
                title: s.title,
                cwd: s.cwd || "",
                updated_at: s.updated_at || "",
                favorite: !!s.favorite,
                sectionHeader: i === 0 ? "MATCHING SESSIONS" : ""
            })
        }
        return out
    }

    readonly property ListModel transcriptModel: ListModel {
        id: entriesModel
    }

    readonly property var engineCommand: {
        const bin = Quickshell.env("AGY_VOICE_BIN") || "agy-voice"
        let args = ["--engine", "--duplex"]
        const raw = Quickshell.env("AGY_VOICE_ENGINE_ARGS")
        if (raw && raw.length > 0) {
            try {
                const parsed = JSON.parse(raw)
                if (Array.isArray(parsed) && parsed.length > 0)
                    args = parsed
            } catch (_) {}
        }
        return [bin, ...args]
    }

    function sendCommand(payload: var): void {
        if (!engineProc.running || quitting) return
        engineProc.write(JSON.stringify(payload) + "\n")
    }

    function submitPrompt(text: string): void {
        const trimmed = text.trim()
        if (trimmed.length === 0) return
        sendCommand({ cmd: "submit_prompt", text: trimmed })
    }

    property string lastStderr: ""

    function toggleMute(): void {
        sendCommand({ cmd: "toggle_mute" })
    }

    function restartEngine(): void {
        if (engineProc.running || quitting) return
        root.status = "starting"
        root.notice = "Restarting local voice engine…"
        root.lastStderr = ""
        engineProc.running = true
    }

    function toggleDuplex(): void {
        sendCommand({ cmd: "toggle_duplex" })
    }

    function toggleMode(): void {
        sendCommand({ cmd: "toggle_mode" })
    }

    function switchRouter(): void {
        closePicker()
        closeSessionPicker()
        sendCommand({ cmd: "switch_router" })
    }

    function toggleSessionPicker(): void {
        if (sessionPickerOpen) {
            closeSessionPicker()
            return
        }
        closePicker()
        typingFocused = false
        sessionFilter = ""
        sessionPickerOpen = true
        sendCommand({ cmd: "refresh_sessions" })
        const items = sessionPickerItems
        let idx = 0
        for (let i = 0; i < items.length; i++) {
            if (items[i].id === activeSessionId && activeSessionId.length > 0) {
                idx = i
                break
            }
        }
        sessionSelected = idx
    }

    function closeSessionPicker(): void {
        sessionPickerOpen = false
        sessionFilter = ""
        sessionSelected = 0
    }

    function refreshSessions(): void {
        sendCommand({ cmd: "refresh_sessions" })
    }

    function resumeSession(id: string): void {
        closeSessionPicker()
        if (id && id.length > 0)
            sendCommand({ cmd: "resume_session", id: id })
    }

    function toggleFavorite(id: string): void {
        if (id && id.length > 0 && id !== "__new__")
            sendCommand({ cmd: "toggle_favorite", id: id })
    }

    function togglePicker(mode: string): void {
        if (pickerMode === mode) {
            closePicker()
            return
        }
        closeSessionPicker()
        if (mode === "thinking" && !hasThinkingOptions) {
            cycleThinking()
            return
        }
        if (mode === "model" && (!availableModels || availableModels.length === 0)) {
            cycleModel()
            return
        }
        typingFocused = false
        pickerFilter = ""
        pickerMode = mode
        const list = mode === "model" ? availableModels : availableThinking
        const activeId = mode === "model" ? modelId : thinkingId
        let idx = 0
        for (let i = 0; i < list.length; i++) {
            if (list[i].id === activeId) {
                idx = i
                break
            }
        }
        pickerSelected = idx
    }

    function closePicker(): void {
        pickerMode = ""
        pickerFilter = ""
        pickerSelected = 0
    }

    function selectModel(id: string): void {
        closePicker()
        if (id && id.length > 0)
            sendCommand({ cmd: "set_model", model_id: id })
    }

    function selectThinking(level: string): void {
        closePicker()
        if (level && level.length > 0)
            sendCommand({ cmd: "set_thinking", level: level })
    }

    function cycleModel(): void {
        sendCommand({ cmd: "cycle_model" })
    }

    function cycleThinking(): void {
        sendCommand({ cmd: "cycle_thinking" })
    }

    function pttToggle(): void {
        sendCommand({ cmd: "ptt_toggle" })
    }

    function pttPress(): void {
        sendCommand({ cmd: "ptt_press" })
    }

    function pttRelease(): void {
        sendCommand({ cmd: "ptt_release" })
    }

    function stopSpeaking(): void {
        sendCommand({ cmd: "stop_speaking" })
    }

    function cancel(): void {
        sendCommand({ cmd: "cancel" })
    }

    function replyModal(optionId: var): void {
        sendCommand({ cmd: "reply_modal", option_id: optionId })
        modalActive = false
    }

    function copyText(content: string): void {
        if (!content || content.length === 0) return
        const job = clipboardComponent.createObject(root, { payload: content })
        job.running = true
    }

    function quit(): void {
        if (quitting) return
        quitting = true
        if (engineProc.running) {
            engineProc.write(JSON.stringify({ cmd: "quit" }) + "\n")
            quitTimer.start()
        } else {
            Qt.quit()
        }
    }

    function handleEngineLine(line: string): void {
        if (!line || line.length === 0) return
        let msg
        try {
            msg = JSON.parse(line)
        } catch (_) {
            return
        }

        switch (msg.event) {
        case "state":
            root.status = msg.status || "listening"
            root.router = msg.router || "AGY"
            root.micMode = msg.mic_mode || "vad"
            root.muted = !!msg.muted
            root.pttActive = !!msg.ptt_active
            root.duplex = !!msg.duplex
            root.sessionTitle = msg.session_title || "Antigravity Voice"
            root.modelId = msg.model_id || root.modelId
            root.modelLabel = msg.model_label || ""
            root.thinkingId = msg.thinking_id !== undefined ? msg.thinking_id : root.thinkingId
            root.thinkingLabel = msg.thinking_label !== undefined ? msg.thinking_label : root.thinkingLabel
            root.tokensUsed = msg.tokens_used || 0
            root.tokensLimit = msg.tokens_limit || 0
            root.activeTool = msg.active_tool || ""
            root.notice = msg.notice || ""
            break
        case "config":
            root.modelId = msg.model_id || ""
            if (msg.model_label && msg.model_label.length > 0)
                root.modelLabel = msg.model_label
            root.availableModels = msg.models || []
            root.thinkingId = msg.thinking_id || ""
            root.thinkingLabel = msg.thinking_label || ""
            root.availableThinking = msg.thinking_levels || []
            break
        case "sessions":
            root.activeSessionId = msg.active_id || ""
            if (msg.title && msg.title.length > 0)
                root.sessionTitle = msg.title
            root.availableSessions = msg.sessions || []
            break
        case "transcript_reset":
            entriesModel.clear()
            root.captionRole = ""
            root.captionText = ""
            root.captionStreaming = false
            break
        case "rms":
            root.rms = msg.level || 0.0
            break
        case "caption":
            root.captionRole = msg.role || ""
            root.captionText = msg.text || ""
            root.captionStreaming = !!msg.streaming
            break
        case "entry_upsert": {
            const idx = msg.index
            const item = {
                role: msg.role || "system",
                entryText: msg.text || "",
                streaming: !!msg.streaming
            }
            if (idx >= 0 && idx < entriesModel.count) {
                entriesModel.set(idx, item)
            } else {
                while (entriesModel.count < idx) {
                    entriesModel.append({ role: "system", entryText: "", streaming: false })
                }
                entriesModel.append(item)
            }
            break
        }
        case "modal":
            if (msg.active) {
                root.closePicker()
                root.closeSessionPicker()
            }
            root.modalActive = !!msg.active
            root.modalTitle = msg.title || ""
            root.modalKind = msg.kind || ""
            root.modalDetail = msg.detail || ""
            root.modalOptions = msg.options || []
            root.modalSelected = 0
            break
        }
    }

    Timer {
        id: quitTimer
        interval: 160
        repeat: false
        onTriggered: Qt.quit()
    }

    Process {
        id: engineProc
        command: root.engineCommand
        stdinEnabled: true
        running: true

        stdout: SplitParser {
            onRead: data => root.handleEngineLine(data)
        }

        stderr: SplitParser {
            onRead: data => {
                const trimmed = data.trim()
                if (trimmed.length > 0) {
                    root.lastStderr = trimmed
                    if (root.status === "starting")
                        root.notice = trimmed
                }
            }
        }

        onExited: (exitCode, _exitStatus) => {
            if (root.quitting || exitCode === 0) {
                Qt.quit()
            } else {
                root.status = "error"
                const detail = root.lastStderr.length > 0 ? root.lastStderr : root.notice
                if (detail.length > 0 && detail !== "Starting local voice engine…" && detail !== "Restarting local voice engine…") {
                    root.notice = detail
                } else {
                    root.notice = "Voice engine exited (code " + exitCode + ") · click ERROR to retry"
                }
            }
        }
    }

    Component {
        id: clipboardComponent
        Process {
            id: copyProc
            property string payload: ""
            command: ["wl-copy", "--", payload]
            onExited: Qt.callLater(() => copyProc.destroy())
        }
    }
}
