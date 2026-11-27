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
    property string sessionTitle: "Antigravity Voice"
    property string modelLabel: "agy acp"
    property int tokensUsed: 0
    property int tokensLimit: 0
    property string activeTool: ""
    property string notice: "Starting local voice engine…"

    property string captionRole: ""
    property string captionText: ""
    property bool captionStreaming: false

    property bool drawerOpen: Quickshell.env("AGY_VOICE_START_EXPANDED") === "1"
    property bool typingFocused: false

    property bool modalActive: false
    property string modalTitle: ""
    property string modalKind: ""
    property string modalDetail: ""
    property var modalOptions: []
    property int modalSelected: 0

    property bool quitting: false

    readonly property bool focusNeeded: modalActive || (drawerOpen && typingFocused)
    readonly property bool busyOrSpeaking: status === "thinking" || status === "speaking" || status === "recording_ptt"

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

    readonly property string tokenBadge: {
        if (tokensLimit <= 0) return ""
        return Math.round(tokensUsed / 1000) + "k / " + Math.round(tokensLimit / 1000) + "k"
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
        sendCommand({ cmd: "switch_router" })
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
            root.modelLabel = msg.model_label || ""
            root.tokensUsed = msg.tokens_used || 0
            root.tokensLimit = msg.tokens_limit || 0
            root.activeTool = msg.active_tool || ""
            root.notice = msg.notice || ""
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
