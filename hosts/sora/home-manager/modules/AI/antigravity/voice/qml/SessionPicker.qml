import QtQuick
import QtQuick.Layouts

Rectangle {
    id: root
    visible: VoiceService.sessionPickerOpen && !VoiceService.modalActive
    focus: visible

    readonly property var items: VoiceService.sessionPickerItems
    readonly property string currentId: VoiceService.activeSessionId
    readonly property int listHeight: Math.min(
        sessionsList.contentHeight > 0
            ? Math.ceil(sessionsList.contentHeight)
            : Math.max(items.length, 1) * 42 + 20,
        VoiceService.drawerOpen ? 280 : 340
    )

    implicitHeight: headerRow.implicitHeight + searchBar.implicitHeight + listHeight + 36
    color: ThemeService.withAlpha(ThemeService.panelAlt, 0.97)
    border.width: 1
    border.color: ThemeService.withAlpha(ThemeService.accent, 0.72)

    function relativeAge(iso: string): string {
        if (!iso || iso.length === 0) return ""
        const ts = Date.parse(iso)
        if (isNaN(ts)) return ""
        const diffSec = Math.max(0, Math.floor((Date.now() - ts) / 1000))
        if (diffSec < 60) return "just now"
        const mins = Math.floor(diffSec / 60)
        if (mins < 60) return mins + "m ago"
        const hrs = Math.floor(mins / 60)
        if (hrs < 24) return hrs + "h ago"
        const days = Math.floor(hrs / 24)
        if (days < 30) return days + "d ago"
        return Math.floor(days / 30) + "mo ago"
    }

    function shortWorkspace(cwd: string): string {
        if (!cwd || cwd.length === 0) return ""
        const cleaned = cwd.replace(/\/+$/, "")
        if (cleaned === "/home/rakki") return "~"
        const parts = cleaned.split("/")
        return parts[parts.length - 1] || cleaned
    }

    function focusSearch(): void {
        if (!visible) return
        searchInput.text = VoiceService.sessionFilter
        searchInput.forceActiveFocus()
        if (VoiceService.sessionSelected >= 0 && VoiceService.sessionSelected < sessionsList.count) {
            sessionsList.positionViewAtIndex(VoiceService.sessionSelected, ListView.Contain)
        }
    }

    function moveSelection(delta: int): void {
        const count = items ? items.length : 0
        if (count <= 0) return
        let next = VoiceService.sessionSelected + delta
        if (next < 0) next = count - 1
        if (next >= count) next = 0
        VoiceService.sessionSelected = next
        sessionsList.positionViewAtIndex(next, ListView.Contain)
    }

    function commitSelection(idx: int): void {
        const count = items ? items.length : 0
        if (idx < 0 || idx >= count) {
            VoiceService.closeSessionPicker()
            return
        }
        const chosen = items[idx]
        VoiceService.resumeSession(chosen.id)
    }

    onVisibleChanged: {
        if (visible)
            Qt.callLater(() => root.focusSearch())
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: 10
        spacing: 6

        // Header Bar
        RowLayout {
            id: headerRow
            Layout.fillWidth: true
            spacing: 8

            Rectangle {
                implicitWidth: badgeText.implicitWidth + 10
                implicitHeight: 18
                color: ThemeService.withAlpha(ThemeService.accent, 0.18)
                border.width: 1
                border.color: ThemeService.accent

                Text {
                    id: badgeText
                    anchors.centerIn: parent
                    text: VoiceService.router + " /RESUME"
                    color: ThemeService.accent
                    font.family: ThemeService.monoFamily
                    font.pixelSize: 10
                    font.weight: Font.Bold
                }
            }

            Text {
                Layout.fillWidth: true
                text: VoiceService.sessionFilter.trim().length > 0
                    ? "Searching all " + (VoiceService.availableSessions ? VoiceService.availableSessions.length : 0) + " sessions"
                    : "★ Favorites + Last 5 recent"
                color: ThemeService.muted
                font.family: ThemeService.fontFamily
                font.pixelSize: 11
                elide: Text.ElideRight
            }

            Text {
                text: "↑/↓ · Enter · ★ fav · Esc"
                color: ThemeService.dim
                font.family: ThemeService.monoFamily
                font.pixelSize: 10
            }

            Rectangle {
                implicitWidth: 20
                implicitHeight: 18
                color: closeBtnMouse.containsMouse
                    ? ThemeService.withAlpha(ThemeService.red, 0.24)
                    : "transparent"
                border.width: 1
                border.color: ThemeService.withAlpha(ThemeService.dim, 0.45)

                Text {
                    anchors.centerIn: parent
                    text: "×"
                    color: closeBtnMouse.containsMouse ? ThemeService.red : ThemeService.muted
                    font.family: ThemeService.monoFamily
                    font.pixelSize: 12
                    font.weight: Font.Bold
                }

                MouseArea {
                    id: closeBtnMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: VoiceService.closeSessionPicker()
                }
            }
        }

        // Search Input
        Rectangle {
            id: searchBar
            Layout.fillWidth: true
            implicitHeight: 28
            color: ThemeService.withAlpha(ThemeService.panel, 0.88)
            border.width: 1
            border.color: searchInput.activeFocus
                ? ThemeService.accent
                : ThemeService.withAlpha(ThemeService.dim, 0.50)

            Text {
                anchors.left: parent.left
                anchors.verticalCenter: parent.verticalCenter
                anchors.leftMargin: 8
                visible: searchInput.text.length === 0
                text: "Search sessions to speak into (title or workspace)…"
                color: ThemeService.dim
                font.family: ThemeService.fontFamily
                font.pixelSize: 11
            }

            TextInput {
                id: searchInput
                anchors.fill: parent
                anchors.leftMargin: 8
                anchors.rightMargin: 8
                verticalAlignment: TextInput.AlignVCenter
                clip: true
                color: ThemeService.text
                selectionColor: ThemeService.accent
                selectedTextColor: ThemeService.panelAlt
                font.family: ThemeService.fontFamily
                font.pixelSize: 12

                onTextChanged: {
                    if (VoiceService.sessionFilter !== text) {
                        VoiceService.sessionFilter = text
                        VoiceService.sessionSelected = 0
                    }
                }

                Keys.onUpPressed: root.moveSelection(-1)
                Keys.onDownPressed: root.moveSelection(1)
                Keys.onReturnPressed: root.commitSelection(VoiceService.sessionSelected)
                Keys.onEnterPressed: root.commitSelection(VoiceService.sessionSelected)
                Keys.onEscapePressed: VoiceService.closeSessionPicker()
            }
        }

        // Session List (New Session + ★ Favorites + 5 Last Recent / Search Matches)
        ListView {
            id: sessionsList
            Layout.fillWidth: true
            Layout.preferredHeight: root.listHeight
            clip: true
            spacing: 3
            boundsBehavior: Flickable.StopAtBounds
            model: root.items

            Text {
                anchors.centerIn: parent
                visible: sessionsList.count === 0
                text: "No matching sessions"
                color: ThemeService.dim
                font.family: ThemeService.fontFamily
                font.pixelSize: 12
            }

            delegate: Column {
                id: delegateRoot
                required property int index
                required property var modelData

                width: sessionsList.width
                spacing: 2

                readonly property bool hasHeader: (modelData.sectionHeader || "").length > 0
                readonly property bool isNewRow: modelData.kind === "new"
                readonly property bool isCurrent: !isNewRow && modelData.id === root.currentId
                readonly property bool isSelected: index === VoiceService.sessionSelected

                Text {
                    visible: delegateRoot.hasHeader
                    text: modelData.sectionHeader || ""
                    color: (modelData.sectionHeader || "").indexOf("★") >= 0
                        ? ThemeService.orange
                        : ThemeService.dim
                    font.family: ThemeService.monoFamily
                    font.pixelSize: 9
                    font.weight: Font.Bold
                    font.letterSpacing: 0.6
                    topPadding: delegateRoot.index > 0 ? 4 : 0
                    leftPadding: 4
                }

                Rectangle {
                    width: delegateRoot.width
                    height: delegateRoot.isNewRow ? 28 : 36
                    color: delegateRoot.isSelected || rowMouse.containsMouse
                        ? ThemeService.withAlpha(ThemeService.accent, 0.20)
                        : (delegateRoot.isCurrent
                            ? ThemeService.withAlpha(ThemeService.green, 0.12)
                            : ThemeService.withAlpha(ThemeService.panel, 0.58))
                    border.width: 1
                    border.color: delegateRoot.isSelected
                        ? ThemeService.accent
                        : (delegateRoot.isCurrent
                            ? ThemeService.withAlpha(ThemeService.green, 0.60)
                            : ThemeService.withAlpha(ThemeService.dim, 0.30))

                    RowLayout {
                        anchors.fill: parent
                        anchors.leftMargin: 8
                        anchors.rightMargin: 8
                        spacing: 8

                        Text {
                            text: delegateRoot.isNewRow
                                ? "+"
                                : (delegateRoot.isCurrent ? "●" : "○")
                            color: delegateRoot.isNewRow
                                ? ThemeService.cyan
                                : (delegateRoot.isCurrent ? ThemeService.green : ThemeService.dim)
                            font.family: ThemeService.monoFamily
                            font.pixelSize: delegateRoot.isNewRow ? 13 : 10
                            font.weight: Font.Bold
                        }

                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 1

                            Text {
                                Layout.fillWidth: true
                                text: delegateRoot.modelData.title || ""
                                color: delegateRoot.isNewRow
                                    ? ThemeService.cyan
                                    : ThemeService.text
                                font.family: ThemeService.fontFamily
                                font.pixelSize: 12
                                font.weight: delegateRoot.isCurrent || delegateRoot.isNewRow
                                    ? Font.DemiBold
                                    : Font.Normal
                                elide: Text.ElideRight
                            }

                            Text {
                                visible: !delegateRoot.isNewRow
                                Layout.fillWidth: true
                                text: {
                                    const ws = root.shortWorkspace(delegateRoot.modelData.cwd || "")
                                    const age = root.relativeAge(delegateRoot.modelData.updated_at || "")
                                    if (ws.length > 0 && age.length > 0) return ws + " · " + age
                                    return ws.length > 0 ? ws : age
                                }
                                color: ThemeService.dim
                                font.family: ThemeService.monoFamily
                                font.pixelSize: 9
                                elide: Text.ElideRight
                            }
                        }

                        // Favorite star toggle button (`★` / `☆`)
                        Rectangle {
                            id: favBtn
                            visible: !delegateRoot.isNewRow
                            implicitWidth: 24
                            implicitHeight: 22
                            z: 2
                            color: favMouse.containsMouse
                                ? ThemeService.withAlpha(ThemeService.orange, 0.22)
                                : "transparent"
                            border.width: delegateRoot.modelData.favorite || favMouse.containsMouse ? 1 : 0
                            border.color: ThemeService.withAlpha(ThemeService.orange, 0.55)

                            Text {
                                anchors.centerIn: parent
                                text: delegateRoot.modelData.favorite ? "★" : "☆"
                                color: delegateRoot.modelData.favorite || favMouse.containsMouse
                                    ? ThemeService.orange
                                    : ThemeService.dim
                                font.family: ThemeService.monoFamily
                                font.pixelSize: 13
                            }

                            MouseArea {
                                id: favMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: VoiceService.toggleFavorite(delegateRoot.modelData.id)
                            }
                        }
                    }

                    MouseArea {
                        id: rowMouse
                        anchors.left: parent.left
                        anchors.top: parent.top
                        anchors.bottom: parent.bottom
                        width: delegateRoot.isNewRow ? parent.width : Math.max(0, parent.width - 34)
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onEntered: VoiceService.sessionSelected = delegateRoot.index
                        onClicked: root.commitSelection(delegateRoot.index)
                    }
                }
            }
        }
    }
}
