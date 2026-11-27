//@ pragma ShellId agy-voice
//@ pragma StateDir $BASE/quickshell/agyVoice

import QtQuick
import QtQuick.Layouts
import Quickshell
import Quickshell.Hyprland
import Quickshell.Io
import Quickshell.Wayland

ShellRoot {
    IpcHandler {
        target: "voice"

        function quit(): string {
            VoiceService.quit()
            return "quitting"
        }

        function toggleDrawer(): string {
            VoiceService.drawerOpen = !VoiceService.drawerOpen
            if (!VoiceService.drawerOpen)
                VoiceService.typingFocused = false
            return VoiceService.drawerOpen ? "expanded" : "compact"
        }

        function pttPress(): string {
            VoiceService.pttPress()
            return "pressed"
        }

        function pttRelease(): string {
            VoiceService.pttRelease()
            return "released"
        }

        function toggleMute(): string {
            VoiceService.toggleMute()
            return "toggled"
        }

        function interrupt(): string {
            VoiceService.cancel()
            return "interrupted"
        }
    }

    PanelWindow {
        id: win

        function focusedScreen() {
            const mon = Hyprland.focusedMonitor
            if (!mon) return Quickshell.screens[0] ?? null
            return Quickshell.screens.find(s => s.name === mon.name) ?? Quickshell.screens[0] ?? null
        }

        screen: focusedScreen()
        visible: true
        color: "transparent"
        exclusionMode: ExclusionMode.Ignore
        anchors {
            bottom: true
        }
        margins.bottom: 44

        implicitWidth: 820
        implicitHeight: Math.min(screen ? screen.height - 64 : 880, 880)

        WlrLayershell.layer: WlrLayer.Overlay
        WlrLayershell.namespace: "agy-voice"
        WlrLayershell.keyboardFocus: VoiceService.focusNeeded
            ? WlrKeyboardFocus.Exclusive
            : WlrKeyboardFocus.None

        // Release focus cleanly when clicking outside the HUD onto a tiled window.
        HyprlandFocusGrab {
            windows: [win]
            active: VoiceService.focusNeeded && !VoiceService.modalActive
            onCleared: {
                VoiceService.typingFocused = false
                if (VoiceService.sessionPickerOpen)
                    VoiceService.closeSessionPicker()
                if (VoiceService.pickerMode.length > 0)
                    VoiceService.closePicker()
            }
        }

        // Only intercept mouse input inside the visible pill/drawer/modal card.
        mask: Region {
            item: hudStack
        }

        Connections {
            target: Hyprland
            function onFocusedMonitorChanged() {
                const next = win.focusedScreen()
                if (next && win.screen !== next)
                    win.screen = next
            }
        }

        function thinkingAccentColor() {
            switch (VoiceService.thinkingId) {
            case "xhigh":
            case "max":
                return ThemeService.orange
            case "high":
                return ThemeService.purple
            case "medium":
                return ThemeService.green
            case "low":
            case "minimal":
                return ThemeService.cyan
            default:
                return ThemeService.dim
            }
        }

        readonly property string compactSubtitle: {
            if (VoiceService.status === "error")
                return VoiceService.notice.length > 0 ? VoiceService.notice : "Voice engine stopped · click ERROR to retry"
            if (VoiceService.activeTool.length > 0 && VoiceService.status === "thinking")
                return "⚙ " + VoiceService.activeTool
            if (VoiceService.notice.length > 0 && (VoiceService.status === "starting" || VoiceService.captionText.length === 0))
                return VoiceService.notice
            if (VoiceService.captionText.length > 0)
                return VoiceService.captionText
            if (VoiceService.muted)
                return "Mic muted · click orb or Super+Shift+A to unmute"
            if (VoiceService.micMode === "ptt")
                return "Hold Super+Shift+A to speak"
            return "Listening · Super+Shift+A for instant PTT / interrupt"
        }

        readonly property bool showSubtitleBanner: !VoiceService.drawerOpen
            && VoiceService.captionText.length > 48

        Column {
            id: hudStack
            width: VoiceService.drawerOpen || VoiceService.modalActive || VoiceService.pickerMode.length > 0 || VoiceService.sessionPickerOpen ? 790 : 780
            anchors.bottom: parent.bottom
            anchors.horizontalCenter: parent.horizontalCenter
            spacing: 6

            Behavior on width {
                NumberAnimation { duration: 150; easing.type: Easing.OutCubic }
            }

            // Floating Permission / Question modal (visible even when drawer is collapsed)
            ModalCard {
                width: parent.width
            }

            // Searchable `/resume` Session Picker arrow menu (★ Favorites + Last 5)
            SessionPicker {
                width: parent.width
            }

            // Floating Model & Thinking Picker popover (works for both AGY and PI)
            ConfigPicker {
                width: parent.width
            }

            // Main Noctalia HUD Card (Compact Pill <-> Expanded Transcript & Prompt Drawer)
            Rectangle {
                id: hudCard
                width: parent.width
                height: VoiceService.drawerOpen
                    ? 460
                    : (win.showSubtitleBanner ? 78 : 46)
                color: ThemeService.withAlpha(ThemeService.panel, 0.84)
                border.width: 1
                border.color: VoiceService.pttActive
                    ? ThemeService.red
                    : (VoiceService.status === "speaking" || VoiceService.status === "hearing_speech"
                        ? ThemeService.withAlpha(ThemeService.statusColor(VoiceService.status), 0.75)
                        : ThemeService.withAlpha(ThemeService.dim, 0.55))

                Behavior on height {
                    NumberAnimation { duration: 160; easing.type: Easing.OutCubic }
                }

                // Top status accent hairline
                Rectangle {
                    anchors.top: parent.top
                    anchors.left: parent.left
                    anchors.right: parent.right
                    height: 2
                    color: ThemeService.statusColor(VoiceService.status)
                    opacity: VoiceService.status === "muted" ? 0.35 : 0.90
                }

                // ============================================================
                // COMPACT FLOATING PILL VIEW
                // ============================================================
                ColumnLayout {
                    anchors.fill: parent
                    anchors.topMargin: 4
                    anchors.bottomMargin: 4
                    anchors.leftMargin: 10
                    anchors.rightMargin: 10
                    spacing: 2
                    visible: !VoiceService.drawerOpen

                    // Multi-word live subtitle ribbon above main pill controls
                    RowLayout {
                        visible: win.showSubtitleBanner
                        Layout.fillWidth: true
                        Layout.topMargin: 2
                        spacing: 6

                        Text {
                            text: VoiceService.captionRole === "user" ? "YOU ›" : "CIEL ›"
                            color: VoiceService.captionRole === "user" ? ThemeService.accent : ThemeService.purple
                            font.family: ThemeService.monoFamily
                            font.pixelSize: 10
                            font.weight: Font.Bold
                        }

                        Text {
                            Layout.fillWidth: true
                            text: VoiceService.captionText
                            color: ThemeService.text
                            font.family: ThemeService.fontFamily
                            font.pixelSize: 12
                            maximumLineCount: 1
                            elide: Text.ElideLeft
                        }
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        spacing: 8

                        // Status Orb + Label (click to mute/unmute, or stop speaking)
                        Rectangle {
                            implicitWidth: statusRow.implicitWidth + 14
                            implicitHeight: 28
                            color: statusMouse.containsMouse
                                ? ThemeService.withAlpha(ThemeService.statusColor(VoiceService.status), 0.22)
                                : ThemeService.withAlpha(ThemeService.panelAlt, 0.72)
                            border.width: 1
                            border.color: ThemeService.withAlpha(ThemeService.statusColor(VoiceService.status), 0.55)

                            RowLayout {
                                id: statusRow
                                anchors.centerIn: parent
                                spacing: 6

                                Rectangle {
                                    width: 8
                                    height: 8
                                    radius: 4
                                    color: ThemeService.statusColor(VoiceService.status)
                                }

                                Text {
                                    text: VoiceService.statusLabel
                                    color: ThemeService.text
                                    font.family: ThemeService.monoFamily
                                    font.pixelSize: 10
                                    font.weight: Font.Bold
                                    font.letterSpacing: 0.6
                                }
                            }

                            MouseArea {
                                id: statusMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: {
                                    if (VoiceService.status === "error")
                                        VoiceService.restartEngine()
                                    else if (VoiceService.status === "speaking")
                                        VoiceService.stopSpeaking()
                                    else
                                        VoiceService.toggleMute()
                                }
                            }
                        }

                        // Live 12-Bar Waveform
                        WaveformMeter {
                            Layout.alignment: Qt.AlignVCenter
                        }

                        // Single-line status / short caption (clicking opens drawer)
                        Item {
                            Layout.fillWidth: true
                            implicitHeight: 28

                            Text {
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.verticalCenter: parent.verticalCenter
                                text: win.showSubtitleBanner
                                    ? (VoiceService.activeTool.length > 0
                                        ? "⚙ " + VoiceService.activeTool
                                        : (VoiceService.notice.length > 0 ? VoiceService.notice : VoiceService.modelLabel))
                                    : win.compactSubtitle
                                color: VoiceService.captionText.length > 0 && !win.showSubtitleBanner
                                    ? ThemeService.text
                                    : ThemeService.muted
                                font.family: ThemeService.fontFamily
                                font.pixelSize: 12
                                elide: Text.ElideRight
                            }

                            MouseArea {
                                anchors.fill: parent
                                cursorShape: Qt.PointingHandCursor
                                onClicked: VoiceService.drawerOpen = true
                            }
                        }

                        // Interrupt / Stop button when speaking, thinking, or recording PTT
                        Rectangle {
                            visible: VoiceService.busyOrSpeaking
                            implicitWidth: stopLabel.implicitWidth + 12
                            implicitHeight: 24
                            color: stopMouse.containsMouse
                                ? ThemeService.withAlpha(ThemeService.red, 0.30)
                                : ThemeService.withAlpha(ThemeService.red, 0.16)
                            border.width: 1
                            border.color: ThemeService.red

                            Text {
                                id: stopLabel
                                anchors.centerIn: parent
                                text: "■ STOP"
                                color: ThemeService.red
                                font.family: ThemeService.monoFamily
                                font.pixelSize: 10
                                font.weight: Font.Bold
                            }

                            MouseArea {
                                id: stopMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: VoiceService.cancel()
                            }
                        }

                        // Router Badge (`AGY` / `PI`)
                        Rectangle {
                            implicitWidth: routerLabel.implicitWidth + 10
                            implicitHeight: 24
                            color: routerMouse.containsMouse
                                ? ThemeService.withAlpha(ThemeService.accent, 0.22)
                                : ThemeService.withAlpha(ThemeService.panelAlt, 0.65)
                            border.width: 1
                            border.color: ThemeService.withAlpha(ThemeService.accent, 0.45)

                            Text {
                                id: routerLabel
                                anchors.centerIn: parent
                                text: VoiceService.router
                                color: ThemeService.accent
                                font.family: ThemeService.monoFamily
                                font.pixelSize: 10
                                font.weight: Font.Bold
                            }

                            MouseArea {
                                id: routerMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: VoiceService.switchRouter()
                            }
                        }

                        // `/resume` Session Arrow Menu Button (left-click: picker, right-click: ★ fav active)
                        Rectangle {
                            implicitWidth: Math.min(compactSessionText.implicitWidth + 16, 128)
                            implicitHeight: 24
                            color: VoiceService.sessionPickerOpen || compactSessionMouse.containsMouse
                                ? ThemeService.withAlpha(ThemeService.accent, 0.22)
                                : ThemeService.withAlpha(ThemeService.panelAlt, 0.65)
                            border.width: 1
                            border.color: VoiceService.sessionPickerOpen
                                ? ThemeService.accent
                                : ThemeService.withAlpha(
                                    VoiceService.activeSessionFavorited ? ThemeService.orange : ThemeService.accent,
                                    0.48
                                )

                            Text {
                                id: compactSessionText
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.verticalCenter: parent.verticalCenter
                                anchors.leftMargin: 6
                                anchors.rightMargin: 6
                                horizontalAlignment: Text.AlignHCenter
                                text: (VoiceService.activeSessionFavorited ? "★ " : "") + VoiceService.compactSessionLabel + " ▾"
                                color: VoiceService.activeSessionFavorited ? ThemeService.orange : ThemeService.text
                                font.family: ThemeService.fontFamily
                                font.pixelSize: 10
                                font.weight: Font.DemiBold
                                elide: Text.ElideRight
                            }

                            MouseArea {
                                id: compactSessionMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                acceptedButtons: Qt.LeftButton | Qt.RightButton
                                cursorShape: Qt.PointingHandCursor
                                onClicked: mouse => {
                                    if (mouse.button === Qt.RightButton && VoiceService.activeSessionId.length > 0)
                                        VoiceService.toggleFavorite(VoiceService.activeSessionId)
                                    else
                                        VoiceService.toggleSessionPicker()
                                }
                            }
                        }

                        // Model Selector Button (left-click: open picker, right-click: cycle)
                        Rectangle {
                            implicitWidth: Math.min(compactModelText.implicitWidth + 18, 138)
                            implicitHeight: 24
                            color: VoiceService.pickerMode === "model" || compactModelMouse.containsMouse
                                ? ThemeService.withAlpha(ThemeService.cyan, 0.22)
                                : ThemeService.withAlpha(ThemeService.panelAlt, 0.65)
                            border.width: 1
                            border.color: VoiceService.pickerMode === "model"
                                ? ThemeService.cyan
                                : ThemeService.withAlpha(ThemeService.cyan, 0.45)

                            Text {
                                id: compactModelText
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.verticalCenter: parent.verticalCenter
                                anchors.leftMargin: 6
                                anchors.rightMargin: 6
                                horizontalAlignment: Text.AlignHCenter
                                text: (VoiceService.modelLabel.length > 0 ? VoiceService.modelLabel : "Model") + " ▾"
                                color: ThemeService.cyan
                                font.family: ThemeService.fontFamily
                                font.pixelSize: 10
                                font.weight: Font.DemiBold
                                elide: Text.ElideMiddle
                            }

                            MouseArea {
                                id: compactModelMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                acceptedButtons: Qt.LeftButton | Qt.RightButton
                                cursorShape: Qt.PointingHandCursor
                                onClicked: mouse => {
                                    if (mouse.button === Qt.RightButton)
                                        VoiceService.cycleModel()
                                    else
                                        VoiceService.togglePicker("model")
                                }
                            }
                        }

                        // Thinking Level Button (left-click: open picker, right-click: cycle)
                        Rectangle {
                            implicitWidth: compactThinkText.implicitWidth + 10
                            implicitHeight: 24
                            color: VoiceService.pickerMode === "thinking" || compactThinkMouse.containsMouse
                                ? ThemeService.withAlpha(win.thinkingAccentColor(), 0.22)
                                : ThemeService.withAlpha(ThemeService.panelAlt, 0.65)
                            border.width: 1
                            border.color: VoiceService.pickerMode === "thinking"
                                ? win.thinkingAccentColor()
                                : ThemeService.withAlpha(win.thinkingAccentColor(), 0.50)
                            opacity: VoiceService.hasThinkingOptions ? 1.0 : 0.55

                            Text {
                                id: compactThinkText
                                anchors.centerIn: parent
                                text: "✦ " + VoiceService.thinkingBadge
                                color: win.thinkingAccentColor()
                                font.family: ThemeService.monoFamily
                                font.pixelSize: 10
                                font.weight: Font.Bold
                            }

                            MouseArea {
                                id: compactThinkMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                acceptedButtons: Qt.LeftButton | Qt.RightButton
                                cursorShape: Qt.PointingHandCursor
                                onClicked: mouse => {
                                    if (mouse.button === Qt.RightButton)
                                        VoiceService.cycleThinking()
                                    else
                                        VoiceService.togglePicker("thinking")
                                }
                            }
                        }

                        // Mode Badge (left-click: VAD/PTT, right-click: Duplex)
                        Rectangle {
                            implicitWidth: modeLabel.implicitWidth + 10
                            implicitHeight: 24
                            color: modeMouse.containsMouse
                                ? ThemeService.withAlpha(ThemeService.purple, 0.22)
                                : ThemeService.withAlpha(ThemeService.panelAlt, 0.65)
                            border.width: 1
                            border.color: ThemeService.withAlpha(
                                VoiceService.duplex && VoiceService.micMode === "vad" ? ThemeService.purple : ThemeService.dim,
                                0.55
                            )

                            Text {
                                id: modeLabel
                                anchors.centerIn: parent
                                text: VoiceService.modeBadge
                                color: VoiceService.duplex && VoiceService.micMode === "vad"
                                    ? ThemeService.purple
                                    : ThemeService.muted
                                font.family: ThemeService.monoFamily
                                font.pixelSize: 10
                                font.weight: Font.DemiBold
                            }

                            MouseArea {
                                id: modeMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                acceptedButtons: Qt.LeftButton | Qt.RightButton
                                cursorShape: Qt.PointingHandCursor
                                onClicked: mouse => {
                                    if (mouse.button === Qt.RightButton)
                                        VoiceService.toggleDuplex()
                                    else
                                        VoiceService.toggleMode()
                                }
                            }
                        }

                        // Expand Drawer Button (`▲`)
                        Rectangle {
                            implicitWidth: expandLabel.implicitWidth + 12
                            implicitHeight: 24
                            color: expandMouse.containsMouse
                                ? ThemeService.withAlpha(ThemeService.accent, 0.22)
                                : ThemeService.withAlpha(ThemeService.panelAlt, 0.65)
                            border.width: 1
                            border.color: ThemeService.withAlpha(ThemeService.dim, 0.45)

                            Text {
                                id: expandLabel
                                anchors.centerIn: parent
                                text: VoiceService.transcriptModel.count > 0
                                    ? "▲ " + VoiceService.transcriptModel.count
                                    : "▲"
                                color: ThemeService.text
                                font.family: ThemeService.monoFamily
                                font.pixelSize: 10
                                font.weight: Font.Bold
                            }

                            MouseArea {
                                id: expandMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: VoiceService.drawerOpen = true
                            }
                        }

                        // Close Button (`×`)
                        Rectangle {
                            implicitWidth: 24
                            implicitHeight: 24
                            color: closeCompactMouse.containsMouse
                                ? ThemeService.withAlpha(ThemeService.red, 0.26)
                                : "transparent"
                            border.width: 1
                            border.color: closeCompactMouse.containsMouse
                                ? ThemeService.red
                                : ThemeService.withAlpha(ThemeService.dim, 0.35)

                            Text {
                                anchors.centerIn: parent
                                text: "×"
                                color: closeCompactMouse.containsMouse ? ThemeService.red : ThemeService.muted
                                font.family: ThemeService.monoFamily
                                font.pixelSize: 14
                                font.weight: Font.Bold
                            }

                            MouseArea {
                                id: closeCompactMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: VoiceService.quit()
                            }
                        }
                    }
                }

                // ============================================================
                // EXPANDED TRANSCRIPT & PROMPT DRAWER VIEW
                // ============================================================
                ColumnLayout {
                    anchors.fill: parent
                    anchors.topMargin: 10
                    anchors.bottomMargin: 10
                    anchors.leftMargin: 12
                    anchors.rightMargin: 12
                    spacing: 8
                    visible: VoiceService.drawerOpen

                    // Header bar
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 8

                        Rectangle {
                            width: 8
                            height: 8
                            radius: 4
                            color: ThemeService.statusColor(VoiceService.status)
                        }

                        Text {
                            text: VoiceService.statusLabel
                            color: ThemeService.statusColor(VoiceService.status)
                            font.family: ThemeService.monoFamily
                            font.pixelSize: 11
                            font.weight: Font.Bold
                        }

                        // Clickable `/resume` Session Selector + ★ Favorite Star in Drawer Header
                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 4

                            Rectangle {
                                Layout.fillWidth: true
                                Layout.maximumWidth: Math.min(drawerSessionRow.implicitWidth + 16, 300)
                                implicitHeight: 22
                                color: VoiceService.sessionPickerOpen || drawerSessionMouse.containsMouse
                                    ? ThemeService.withAlpha(ThemeService.accent, 0.22)
                                    : ThemeService.withAlpha(ThemeService.panelAlt, 0.72)
                                border.width: 1
                                border.color: VoiceService.sessionPickerOpen
                                    ? ThemeService.accent
                                    : ThemeService.withAlpha(ThemeService.dim, 0.48)

                                RowLayout {
                                    id: drawerSessionRow
                                    anchors.fill: parent
                                    anchors.leftMargin: 7
                                    anchors.rightMargin: 7
                                    spacing: 5

                                    Text {
                                        Layout.fillWidth: true
                                        text: VoiceService.sessionTitle
                                        color: ThemeService.text
                                        font.family: ThemeService.fontFamily
                                        font.pixelSize: 11
                                        font.weight: Font.DemiBold
                                        elide: Text.ElideRight
                                    }

                                    Text {
                                        text: "▾"
                                        color: ThemeService.accent
                                        font.family: ThemeService.monoFamily
                                        font.pixelSize: 10
                                        font.weight: Font.Bold
                                    }
                                }

                                MouseArea {
                                    id: drawerSessionMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    onClicked: VoiceService.toggleSessionPicker()
                                }
                            }

                            Rectangle {
                                visible: VoiceService.activeSessionId.length > 0
                                implicitWidth: 22
                                implicitHeight: 22
                                color: drawerFavMouse.containsMouse
                                    ? ThemeService.withAlpha(ThemeService.orange, 0.22)
                                    : ThemeService.withAlpha(ThemeService.panelAlt, 0.65)
                                border.width: 1
                                border.color: VoiceService.activeSessionFavorited
                                    ? ThemeService.withAlpha(ThemeService.orange, 0.65)
                                    : ThemeService.withAlpha(ThemeService.dim, 0.40)

                                Text {
                                    anchors.centerIn: parent
                                    text: VoiceService.activeSessionFavorited ? "★" : "☆"
                                    color: VoiceService.activeSessionFavorited || drawerFavMouse.containsMouse
                                        ? ThemeService.orange
                                        : ThemeService.dim
                                    font.family: ThemeService.monoFamily
                                    font.pixelSize: 12
                                }

                                MouseArea {
                                    id: drawerFavMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    onClicked: VoiceService.toggleFavorite(VoiceService.activeSessionId)
                                }
                            }

                            Item { Layout.fillWidth: true }
                        }

                        Text {
                            visible: VoiceService.tokenBadge.length > 0
                            text: VoiceService.tokenBadge
                            color: ThemeService.dim
                            font.family: ThemeService.monoFamily
                            font.pixelSize: 10
                        }

                        // Router chip
                        Rectangle {
                            implicitWidth: drawerRouterText.implicitWidth + 12
                            implicitHeight: 22
                            color: drawerRouterMouse.containsMouse
                                ? ThemeService.withAlpha(ThemeService.accent, 0.24)
                                : ThemeService.withAlpha(ThemeService.panelAlt, 0.75)
                            border.width: 1
                            border.color: ThemeService.withAlpha(ThemeService.accent, 0.55)

                            Text {
                                id: drawerRouterText
                                anchors.centerIn: parent
                                text: VoiceService.router
                                color: ThemeService.accent
                                font.family: ThemeService.monoFamily
                                font.pixelSize: 10
                                font.weight: Font.Bold
                            }

                            MouseArea {
                                id: drawerRouterMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: VoiceService.switchRouter()
                            }
                        }

                        // Model chip (left-click: picker, right-click: cycle)
                        Rectangle {
                            implicitWidth: Math.min(drawerModelText.implicitWidth + 16, 175)
                            implicitHeight: 22
                            color: VoiceService.pickerMode === "model" || drawerModelMouse.containsMouse
                                ? ThemeService.withAlpha(ThemeService.cyan, 0.24)
                                : ThemeService.withAlpha(ThemeService.panelAlt, 0.75)
                            border.width: 1
                            border.color: VoiceService.pickerMode === "model"
                                ? ThemeService.cyan
                                : ThemeService.withAlpha(ThemeService.cyan, 0.55)

                            Text {
                                id: drawerModelText
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.verticalCenter: parent.verticalCenter
                                anchors.leftMargin: 6
                                anchors.rightMargin: 6
                                horizontalAlignment: Text.AlignHCenter
                                text: (VoiceService.modelLabel.length > 0 ? VoiceService.modelLabel : "Model") + " ▾"
                                color: ThemeService.cyan
                                font.family: ThemeService.fontFamily
                                font.pixelSize: 10
                                font.weight: Font.DemiBold
                                elide: Text.ElideMiddle
                            }

                            MouseArea {
                                id: drawerModelMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                acceptedButtons: Qt.LeftButton | Qt.RightButton
                                cursorShape: Qt.PointingHandCursor
                                onClicked: mouse => {
                                    if (mouse.button === Qt.RightButton)
                                        VoiceService.cycleModel()
                                    else
                                        VoiceService.togglePicker("model")
                                }
                            }
                        }

                        // Thinking Level chip (left-click: picker, right-click: cycle)
                        Rectangle {
                            implicitWidth: drawerThinkText.implicitWidth + 12
                            implicitHeight: 22
                            color: VoiceService.pickerMode === "thinking" || drawerThinkMouse.containsMouse
                                ? ThemeService.withAlpha(win.thinkingAccentColor(), 0.24)
                                : ThemeService.withAlpha(ThemeService.panelAlt, 0.75)
                            border.width: 1
                            border.color: VoiceService.pickerMode === "thinking"
                                ? win.thinkingAccentColor()
                                : ThemeService.withAlpha(win.thinkingAccentColor(), 0.55)
                            opacity: VoiceService.hasThinkingOptions ? 1.0 : 0.55

                            Text {
                                id: drawerThinkText
                                anchors.centerIn: parent
                                text: "✦ " + VoiceService.thinkingBadge + " ▾"
                                color: win.thinkingAccentColor()
                                font.family: ThemeService.monoFamily
                                font.pixelSize: 10
                                font.weight: Font.Bold
                            }

                            MouseArea {
                                id: drawerThinkMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                acceptedButtons: Qt.LeftButton | Qt.RightButton
                                cursorShape: Qt.PointingHandCursor
                                onClicked: mouse => {
                                    if (mouse.button === Qt.RightButton)
                                        VoiceService.cycleThinking()
                                    else
                                        VoiceService.togglePicker("thinking")
                                }
                            }
                        }

                        // Mode chip (VAD / PTT)
                        Rectangle {
                            implicitWidth: drawerModeText.implicitWidth + 12
                            implicitHeight: 22
                            color: drawerModeMouse.containsMouse
                                ? ThemeService.withAlpha(ThemeService.cyan, 0.22)
                                : ThemeService.withAlpha(ThemeService.panelAlt, 0.75)
                            border.width: 1
                            border.color: ThemeService.withAlpha(ThemeService.cyan, 0.45)

                            Text {
                                id: drawerModeText
                                anchors.centerIn: parent
                                text: VoiceService.micMode.toUpperCase()
                                color: ThemeService.cyan
                                font.family: ThemeService.monoFamily
                                font.pixelSize: 10
                                font.weight: Font.Bold
                            }

                            MouseArea {
                                id: drawerModeMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: VoiceService.toggleMode()
                            }
                        }

                        // Duplex chip
                        Rectangle {
                            visible: VoiceService.micMode === "vad"
                            implicitWidth: drawerDuplexText.implicitWidth + 12
                            implicitHeight: 22
                            color: VoiceService.duplex
                                ? ThemeService.withAlpha(ThemeService.purple, 0.22)
                                : ThemeService.withAlpha(ThemeService.panelAlt, 0.65)
                            border.width: 1
                            border.color: VoiceService.duplex
                                ? ThemeService.purple
                                : ThemeService.withAlpha(ThemeService.dim, 0.45)

                            Text {
                                id: drawerDuplexText
                                anchors.centerIn: parent
                                text: "DUPLEX"
                                color: VoiceService.duplex ? ThemeService.purple : ThemeService.dim
                                font.family: ThemeService.monoFamily
                                font.pixelSize: 10
                                font.weight: Font.Bold
                            }

                            MouseArea {
                                anchors.fill: parent
                                cursorShape: Qt.PointingHandCursor
                                onClicked: VoiceService.toggleDuplex()
                            }
                        }

                        // Mute chip
                        Rectangle {
                            implicitWidth: drawerMuteText.implicitWidth + 12
                            implicitHeight: 22
                            color: VoiceService.muted
                                ? ThemeService.withAlpha(ThemeService.red, 0.22)
                                : ThemeService.withAlpha(ThemeService.panelAlt, 0.75)
                            border.width: 1
                            border.color: VoiceService.muted
                                ? ThemeService.red
                                : ThemeService.withAlpha(ThemeService.dim, 0.45)

                            Text {
                                id: drawerMuteText
                                anchors.centerIn: parent
                                text: VoiceService.muted ? "MUTED" : "MIC ON"
                                color: VoiceService.muted ? ThemeService.red : ThemeService.green
                                font.family: ThemeService.monoFamily
                                font.pixelSize: 10
                                font.weight: Font.Bold
                            }

                            MouseArea {
                                anchors.fill: parent
                                cursorShape: Qt.PointingHandCursor
                                onClicked: VoiceService.toggleMute()
                            }
                        }

                        // Collapse (`▼`)
                        Rectangle {
                            implicitWidth: 24
                            implicitHeight: 22
                            color: collapseMouse.containsMouse
                                ? ThemeService.withAlpha(ThemeService.accent, 0.22)
                                : ThemeService.withAlpha(ThemeService.panelAlt, 0.65)
                            border.width: 1
                            border.color: ThemeService.withAlpha(ThemeService.dim, 0.45)

                            Text {
                                anchors.centerIn: parent
                                text: "▼"
                                color: ThemeService.text
                                font.family: ThemeService.monoFamily
                                font.pixelSize: 10
                            }

                            MouseArea {
                                id: collapseMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: {
                                    VoiceService.typingFocused = false
                                    promptInput.focus = false
                                    VoiceService.drawerOpen = false
                                }
                            }
                        }

                        // Quit (`×`)
                        Rectangle {
                            implicitWidth: 24
                            implicitHeight: 22
                            color: closeDrawerMouse.containsMouse
                                ? ThemeService.withAlpha(ThemeService.red, 0.28)
                                : "transparent"
                            border.width: 1
                            border.color: closeDrawerMouse.containsMouse
                                ? ThemeService.red
                                : ThemeService.withAlpha(ThemeService.dim, 0.45)

                            Text {
                                anchors.centerIn: parent
                                text: "×"
                                color: closeDrawerMouse.containsMouse ? ThemeService.red : ThemeService.muted
                                font.family: ThemeService.monoFamily
                                font.pixelSize: 14
                                font.weight: Font.Bold
                            }

                            MouseArea {
                                id: closeDrawerMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: VoiceService.quit()
                            }
                        }
                    }

                    // Notice / Active tool strip
                    Rectangle {
                        visible: VoiceService.notice.length > 0 || VoiceService.activeTool.length > 0
                        Layout.fillWidth: true
                        implicitHeight: 22
                        color: ThemeService.withAlpha(ThemeService.panelAlt, 0.72)
                        border.width: 1
                        border.color: ThemeService.withAlpha(ThemeService.dim, 0.35)

                        Text {
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.verticalCenter: parent.verticalCenter
                            anchors.leftMargin: 8
                            anchors.rightMargin: 8
                            text: VoiceService.activeTool.length > 0
                                ? "⚙ Active tool: " + VoiceService.activeTool
                                : VoiceService.notice
                            color: VoiceService.activeTool.length > 0 ? ThemeService.cyan : ThemeService.yellow
                            font.family: ThemeService.monoFamily
                            font.pixelSize: 10
                            elide: Text.ElideRight
                        }
                    }

                    // Scrollable Transcript
                    TranscriptView {
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                    }

                    // Bottom Voice + Prompt Input Bar
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 8

                        // Hold or Click PTT Button
                        Rectangle {
                            implicitWidth: pttBtnLabel.implicitWidth + 16
                            implicitHeight: 32
                            color: VoiceService.pttActive
                                ? ThemeService.withAlpha(ThemeService.red, 0.32)
                                : (pttBtnMouse.containsMouse
                                    ? ThemeService.withAlpha(ThemeService.accent, 0.22)
                                    : ThemeService.withAlpha(ThemeService.panelAlt, 0.80))
                            border.width: 1
                            border.color: VoiceService.pttActive
                                ? ThemeService.red
                                : ThemeService.withAlpha(ThemeService.dim, 0.55)

                            Text {
                                id: pttBtnLabel
                                anchors.centerIn: parent
                                text: VoiceService.pttActive ? "● REC" : "● PTT"
                                color: VoiceService.pttActive ? ThemeService.red : ThemeService.text
                                font.family: ThemeService.monoFamily
                                font.pixelSize: 11
                                font.weight: Font.Bold
                            }

                            MouseArea {
                                id: pttBtnMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onPressed: VoiceService.pttPress()
                                onReleased: VoiceService.pttRelease()
                            }
                        }

                        WaveformMeter {
                            Layout.alignment: Qt.AlignVCenter
                        }

                        // Prompt Input Box (acquires OnDemand keyboard focus only when clicked)
                        Rectangle {
                            Layout.fillWidth: true
                            implicitHeight: 32
                            color: ThemeService.withAlpha(ThemeService.panelAlt, 0.90)
                            border.width: 1
                            border.color: VoiceService.typingFocused
                                ? ThemeService.accent
                                : ThemeService.withAlpha(ThemeService.dim, 0.50)

                            Text {
                                anchors.left: parent.left
                                anchors.verticalCenter: parent.verticalCenter
                                anchors.leftMargin: 10
                                visible: promptInput.text.length === 0 && !promptInput.activeFocus
                                text: "Click to type a prompt to Ciel… (Esc releases focus)"
                                color: ThemeService.dim
                                font.family: ThemeService.fontFamily
                                font.pixelSize: 12
                            }

                            TextInput {
                                id: promptInput
                                anchors.fill: parent
                                anchors.leftMargin: 10
                                anchors.rightMargin: 10
                                verticalAlignment: TextInput.AlignVCenter
                                clip: true
                                color: ThemeService.text
                                selectionColor: ThemeService.accent
                                selectedTextColor: ThemeService.panelAlt
                                font.family: ThemeService.fontFamily
                                font.pixelSize: 12

                                onActiveFocusChanged: {
                                    if (!activeFocus && VoiceService.typingFocused)
                                        VoiceService.typingFocused = false
                                }

                                Keys.onReturnPressed: {
                                    const txt = promptInput.text.trim()
                                    if (txt.length > 0) {
                                        VoiceService.submitPrompt(txt)
                                        promptInput.text = ""
                                    }
                                    VoiceService.typingFocused = false
                                    promptInput.focus = false
                                }

                                Keys.onEnterPressed: {
                                    const txt = promptInput.text.trim()
                                    if (txt.length > 0) {
                                        VoiceService.submitPrompt(txt)
                                        promptInput.text = ""
                                    }
                                    VoiceService.typingFocused = false
                                    promptInput.focus = false
                                }

                                Keys.onEscapePressed: {
                                    VoiceService.typingFocused = false
                                    promptInput.focus = false
                                }
                            }

                            MouseArea {
                                anchors.fill: parent
                                visible: !VoiceService.typingFocused
                                cursorShape: Qt.IBeamCursor
                                onClicked: {
                                    if (VoiceService.sessionPickerOpen)
                                        VoiceService.closeSessionPicker()
                                    if (VoiceService.pickerMode.length > 0)
                                        VoiceService.closePicker()
                                    VoiceService.typingFocused = true
                                    Qt.callLater(() => promptInput.forceActiveFocus())
                                }
                            }
                        }

                        // Stop / Send Action Button
                        Rectangle {
                            implicitWidth: actionBtnText.implicitWidth + 16
                            implicitHeight: 32
                            readonly property bool canSend: promptInput.text.trim().length > 0
                            color: VoiceService.busyOrSpeaking && !canSend
                                ? ThemeService.withAlpha(ThemeService.red, 0.24)
                                : (canSend
                                    ? ThemeService.withAlpha(ThemeService.accent, 0.26)
                                    : ThemeService.withAlpha(ThemeService.panelAlt, 0.65))
                            border.width: 1
                            border.color: VoiceService.busyOrSpeaking && !canSend
                                ? ThemeService.red
                                : (canSend ? ThemeService.accent : ThemeService.withAlpha(ThemeService.dim, 0.45))

                            Text {
                                id: actionBtnText
                                anchors.centerIn: parent
                                text: parent.canSend ? "SEND" : (VoiceService.busyOrSpeaking ? "■ STOP" : "SEND")
                                color: parent.canSend
                                    ? ThemeService.accent
                                    : (VoiceService.busyOrSpeaking ? ThemeService.red : ThemeService.dim)
                                font.family: ThemeService.monoFamily
                                font.pixelSize: 10
                                font.weight: Font.Bold
                            }

                            MouseArea {
                                anchors.fill: parent
                                cursorShape: Qt.PointingHandCursor
                                onClicked: {
                                    const txt = promptInput.text.trim()
                                    if (txt.length > 0) {
                                        VoiceService.submitPrompt(txt)
                                        promptInput.text = ""
                                        VoiceService.typingFocused = false
                                        promptInput.focus = false
                                    } else if (VoiceService.busyOrSpeaking) {
                                        VoiceService.cancel()
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
