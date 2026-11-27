import QtQuick
import QtQuick.Layouts

Rectangle {
    id: root
    visible: VoiceService.pickerMode.length > 0 && !VoiceService.modalActive
    focus: visible && !showFilterInput

    readonly property bool isModelPicker: VoiceService.pickerMode === "model"
    readonly property bool showFilterInput: isModelPicker && (VoiceService.availableModels ? VoiceService.availableModels.length > 6 : false)
    readonly property var items: VoiceService.pickerFilteredOptions
    readonly property string currentId: isModelPicker ? VoiceService.modelId : VoiceService.thinkingId
    readonly property int listHeight: Math.min(Math.max(items.length, 1) * 30, VoiceService.drawerOpen ? 196 : 260)

    implicitHeight: headerRow.implicitHeight + (showFilterInput ? 34 : 0) + listHeight + 28
    color: ThemeService.withAlpha(ThemeService.panelAlt, 0.96)
    border.width: 1
    border.color: isModelPicker
        ? ThemeService.withAlpha(ThemeService.cyan, 0.70)
        : ThemeService.withAlpha(ThemeService.purple, 0.70)

    function focusPicker(): void {
        if (!visible) return
        if (showFilterInput) {
            filterInput.text = VoiceService.pickerFilter
            filterInput.forceActiveFocus()
        } else {
            root.forceActiveFocus()
        }
        if (VoiceService.pickerSelected >= 0 && VoiceService.pickerSelected < optionsList.count) {
            optionsList.positionViewAtIndex(VoiceService.pickerSelected, ListView.Contain)
        }
    }

    function moveSelection(delta: int): void {
        const count = items ? items.length : 0
        if (count <= 0) return
        let next = VoiceService.pickerSelected + delta
        if (next < 0) next = count - 1
        if (next >= count) next = 0
        VoiceService.pickerSelected = next
        optionsList.positionViewAtIndex(next, ListView.Contain)
    }

    function commitSelection(idx: int): void {
        const count = items ? items.length : 0
        if (idx < 0 || idx >= count) {
            VoiceService.closePicker()
            return
        }
        const chosen = items[idx]
        if (isModelPicker)
            VoiceService.selectModel(chosen.id)
        else
            VoiceService.selectThinking(chosen.id)
    }

    onVisibleChanged: {
        if (visible)
            Qt.callLater(() => root.focusPicker())
    }

    Connections {
        target: VoiceService
        function onPickerModeChanged() {
            if (root.visible)
                Qt.callLater(() => root.focusPicker())
        }
    }

    Keys.onPressed: event => {
        if (!root.visible) return
        if (event.key === Qt.Key_Escape) {
            VoiceService.closePicker()
            event.accepted = true
        } else if (event.key === Qt.Key_Up || (!showFilterInput && event.key === Qt.Key_K)) {
            root.moveSelection(-1)
            event.accepted = true
        } else if (event.key === Qt.Key_Down || (!showFilterInput && event.key === Qt.Key_J)) {
            root.moveSelection(1)
            event.accepted = true
        } else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
            root.commitSelection(VoiceService.pickerSelected)
            event.accepted = true
        } else if (!showFilterInput && event.key >= Qt.Key_1 && event.key <= Qt.Key_9) {
            const idx = event.key - Qt.Key_1
            if (idx >= 0 && idx < items.length) {
                root.commitSelection(idx)
                event.accepted = true
            }
        }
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
                implicitWidth: badgeLabel.implicitWidth + 10
                implicitHeight: 18
                color: ThemeService.withAlpha(root.isModelPicker ? ThemeService.cyan : ThemeService.purple, 0.18)
                border.width: 1
                border.color: root.isModelPicker ? ThemeService.cyan : ThemeService.purple

                Text {
                    id: badgeLabel
                    anchors.centerIn: parent
                    text: VoiceService.router + (root.isModelPicker ? " MODEL" : " THINKING")
                    color: root.isModelPicker ? ThemeService.cyan : ThemeService.purple
                    font.family: ThemeService.monoFamily
                    font.pixelSize: 10
                    font.weight: Font.Bold
                }
            }

            Text {
                Layout.fillWidth: true
                text: root.isModelPicker
                    ? "Active: " + VoiceService.modelLabel
                    : "Active: " + (VoiceService.thinkingLabel.length > 0 ? VoiceService.thinkingLabel : "Fixed")
                color: ThemeService.muted
                font.family: ThemeService.fontFamily
                font.pixelSize: 11
                elide: Text.ElideRight
            }

            Text {
                text: "↑/↓ · Enter · Esc"
                color: ThemeService.dim
                font.family: ThemeService.monoFamily
                font.pixelSize: 10
            }

            Rectangle {
                implicitWidth: 20
                implicitHeight: 18
                color: closePickerMouse.containsMouse
                    ? ThemeService.withAlpha(ThemeService.red, 0.24)
                    : "transparent"
                border.width: 1
                border.color: ThemeService.withAlpha(ThemeService.dim, 0.45)

                Text {
                    anchors.centerIn: parent
                    text: "×"
                    color: closePickerMouse.containsMouse ? ThemeService.red : ThemeService.muted
                    font.family: ThemeService.monoFamily
                    font.pixelSize: 12
                    font.weight: Font.Bold
                }

                MouseArea {
                    id: closePickerMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: VoiceService.closePicker()
                }
            }
        }

        // Instant Filter Input (shown for Model catalogs > 6 entries)
        Rectangle {
            visible: root.showFilterInput
            Layout.fillWidth: true
            implicitHeight: 28
            color: ThemeService.withAlpha(ThemeService.panel, 0.85)
            border.width: 1
            border.color: filterInput.activeFocus
                ? ThemeService.cyan
                : ThemeService.withAlpha(ThemeService.dim, 0.50)

            Text {
                anchors.left: parent.left
                anchors.verticalCenter: parent.verticalCenter
                anchors.leftMargin: 8
                visible: filterInput.text.length === 0
                text: "Filter models by name or provider (e.g. sol, opus, neon, ollama)…"
                color: ThemeService.dim
                font.family: ThemeService.fontFamily
                font.pixelSize: 11
            }

            TextInput {
                id: filterInput
                anchors.fill: parent
                anchors.leftMargin: 8
                anchors.rightMargin: 8
                verticalAlignment: TextInput.AlignVCenter
                clip: true
                color: ThemeService.text
                selectionColor: ThemeService.cyan
                selectedTextColor: ThemeService.panelAlt
                font.family: ThemeService.fontFamily
                font.pixelSize: 12

                onTextChanged: {
                    if (VoiceService.pickerFilter !== text) {
                        VoiceService.pickerFilter = text
                        VoiceService.pickerSelected = 0
                    }
                }

                Keys.onUpPressed: root.moveSelection(-1)
                Keys.onDownPressed: root.moveSelection(1)
                Keys.onReturnPressed: root.commitSelection(VoiceService.pickerSelected)
                Keys.onEnterPressed: root.commitSelection(VoiceService.pickerSelected)
                Keys.onEscapePressed: VoiceService.closePicker()
            }
        }

        // Scrollable Options List
        ListView {
            id: optionsList
            Layout.fillWidth: true
            Layout.preferredHeight: root.listHeight
            clip: true
            spacing: 2
            boundsBehavior: Flickable.StopAtBounds
            model: root.items

            Text {
                anchors.centerIn: parent
                visible: optionsList.count === 0
                text: "No matching options"
                color: ThemeService.dim
                font.family: ThemeService.fontFamily
                font.pixelSize: 12
            }

            delegate: Rectangle {
                required property int index
                required property var modelData

                width: optionsList.width
                height: 28
                readonly property bool isCurrent: modelData.id === root.currentId
                readonly property bool isSelected: index === VoiceService.pickerSelected

                color: isSelected || rowMouse.containsMouse
                    ? ThemeService.withAlpha(root.isModelPicker ? ThemeService.cyan : ThemeService.purple, 0.20)
                    : (isCurrent
                        ? ThemeService.withAlpha(ThemeService.green, 0.10)
                        : ThemeService.withAlpha(ThemeService.panel, 0.55))
                border.width: 1
                border.color: isSelected
                    ? (root.isModelPicker ? ThemeService.cyan : ThemeService.purple)
                    : (isCurrent
                        ? ThemeService.withAlpha(ThemeService.green, 0.55)
                        : ThemeService.withAlpha(ThemeService.dim, 0.30))

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: 8
                    anchors.rightMargin: 8
                    spacing: 8

                    Text {
                        text: parent.parent.isCurrent ? "●" : "○"
                        color: parent.parent.isCurrent ? ThemeService.green : ThemeService.dim
                        font.family: ThemeService.monoFamily
                        font.pixelSize: 10
                    }

                    Text {
                        visible: !root.showFilterInput && index < 9
                        text: "[" + (index + 1) + "]"
                        color: ThemeService.dim
                        font.family: ThemeService.monoFamily
                        font.pixelSize: 10
                    }

                    Text {
                        Layout.fillWidth: true
                        text: modelData.label || modelData.id || ""
                        color: ThemeService.text
                        font.family: ThemeService.fontFamily
                        font.pixelSize: 12
                        font.weight: parent.parent.isCurrent ? Font.Bold : Font.Normal
                        elide: Text.ElideRight
                    }

                    Rectangle {
                        visible: (modelData.group || "").length > 0
                        implicitWidth: groupText.implicitWidth + 10
                        implicitHeight: 18
                        color: ThemeService.withAlpha(ThemeService.panelAlt, 0.85)
                        border.width: 1
                        border.color: {
                            const g = modelData.group || ""
                            if (g === "openai-codex") return ThemeService.withAlpha(ThemeService.green, 0.65)
                            if (g === "ollama") return ThemeService.withAlpha(ThemeService.cyan, 0.65)
                            if (g === "anthropic") return ThemeService.withAlpha(ThemeService.orange, 0.65)
                            if (g === "hyper" || g === "deepseek") return ThemeService.withAlpha(ThemeService.purple, 0.65)
                            return ThemeService.withAlpha(ThemeService.dim, 0.45)
                        }

                        Text {
                            id: groupText
                            anchors.centerIn: parent
                            text: modelData.group || ""
                            color: {
                                const g = modelData.group || ""
                                if (g === "openai-codex") return ThemeService.green
                                if (g === "ollama") return ThemeService.cyan
                                if (g === "anthropic") return ThemeService.orange
                                if (g === "hyper" || g === "deepseek") return ThemeService.purple
                                return ThemeService.muted
                            }
                            font.family: ThemeService.monoFamily
                            font.pixelSize: 9
                            font.weight: Font.DemiBold
                        }
                    }
                }

                MouseArea {
                    id: rowMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onEntered: VoiceService.pickerSelected = index
                    onClicked: root.commitSelection(index)
                }
            }
        }
    }
}
