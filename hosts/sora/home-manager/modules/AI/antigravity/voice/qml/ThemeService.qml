pragma Singleton

import QtQuick
import Quickshell
import Quickshell.Io

Singleton {
    id: root

    readonly property string fontFamily: "Noto Sans"
    readonly property string monoFamily: "monospace"

    readonly property color panel: paletteAdapter.vars.panel
    readonly property color panelAlt: paletteAdapter.vars.panelAlt
    readonly property color accent: paletteAdapter.vars.accent
    readonly property color purple: paletteAdapter.vars.purple
    readonly property color orange: paletteAdapter.vars.orange
    readonly property color cyan: paletteAdapter.vars.cyan
    readonly property color green: paletteAdapter.vars.green
    readonly property color yellow: paletteAdapter.vars.yellow
    readonly property color red: paletteAdapter.vars.red
    readonly property color text: paletteAdapter.vars.text
    readonly property color muted: paletteAdapter.vars.muted
    readonly property color dim: paletteAdapter.vars.dim

    function withAlpha(c: color, alpha: real): color {
        return Qt.rgba(c.r, c.g, c.b, alpha)
    }

    function statusColor(status: string): color {
        switch (status) {
        case "listening":
            return root.green
        case "hearing_speech":
            return root.purple
        case "recording_ptt":
        case "error":
            return root.red
        case "transcribing":
            return root.cyan
        case "thinking":
            return root.purple
        case "speaking":
            return root.cyan
        case "starting":
            return root.yellow
        case "muted":
        default:
            return root.dim
        }
    }

    FileView {
        id: paletteFile
        path: (Quickshell.env("XDG_CONFIG_HOME") || (Quickshell.env("HOME") + "/.config"))
            + "/antigravity/palette.json"
        watchChanges: true
        printErrors: false
        onFileChanged: reload()

        JsonAdapter {
            id: paletteAdapter
            property string name: "noctalia"
            property string appearance: "dark"
            property JsonObject vars: JsonObject {
                property color panel: "#313244"
                property color panelAlt: "#1e1e2e"
                property color accent: "#89b4fa"
                property color purple: "#cba6f7"
                property color orange: "#fab387"
                property color cyan: "#94e2d5"
                property color green: "#a6e3a1"
                property color yellow: "#f9e2af"
                property color red: "#f38ba8"
                property color text: "#cdd6f4"
                property color muted: "#a6adc8"
                property color dim: "#6c7086"
            }
        }
    }
}
