import QtQuick
import QtQuick.Layouts

Rectangle {
    id: root
    visible: VoiceService.modalActive
    focus: VoiceService.modalActive
    implicitHeight: contentCol.implicitHeight + 24
    color: ThemeService.withAlpha(ThemeService.panelAlt, 0.96)
    border.width: 1
    border.color: ThemeService.yellow

    onVisibleChanged: {
        if (visible)
            Qt.callLater(() => root.forceActiveFocus())
    }

    Keys.onPressed: event => {
        if (!VoiceService.modalActive) return
        const count = VoiceService.modalOptions ? VoiceService.modalOptions.length : 0
        if (event.key === Qt.Key_Escape) {
            VoiceService.replyModal(null)
            event.accepted = true
        } else if (event.key === Qt.Key_Up || event.key === Qt.Key_K) {
            if (VoiceService.modalSelected > 0)
                VoiceService.modalSelected--
            event.accepted = true
        } else if (event.key === Qt.Key_Down || event.key === Qt.Key_J) {
            if (VoiceService.modalSelected + 1 < count)
                VoiceService.modalSelected++
            event.accepted = true
        } else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
            if (count > 0 && VoiceService.modalSelected < count) {
                VoiceService.replyModal(VoiceService.modalOptions[VoiceService.modalSelected].option_id)
            } else {
                VoiceService.replyModal(null)
            }
            event.accepted = true
        } else if (event.key >= Qt.Key_1 && event.key <= Qt.Key_9) {
            const idx = event.key - Qt.Key_1
            if (idx >= 0 && idx < count) {
                VoiceService.replyModal(VoiceService.modalOptions[idx].option_id)
                event.accepted = true
            }
        }
    }

    ColumnLayout {
        id: contentCol
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.margins: 12
        spacing: 8

        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            Rectangle {
                implicitWidth: badgeText.implicitWidth + 10
                implicitHeight: 18
                color: ThemeService.withAlpha(ThemeService.yellow, 0.18)
                border.width: 1
                border.color: ThemeService.yellow

                Text {
                    id: badgeText
                    anchors.centerIn: parent
                    text: VoiceService.modalKind === "question" ? "DECISION" : "PERMISSION"
                    color: ThemeService.yellow
                    font.family: ThemeService.monoFamily
                    font.pixelSize: 10
                    font.weight: Font.Bold
                }
            }

            Text {
                Layout.fillWidth: true
                text: VoiceService.modalTitle
                color: ThemeService.text
                font.family: ThemeService.fontFamily
                font.pixelSize: 13
                font.weight: Font.DemiBold
                wrapMode: Text.Wrap
            }
        }

        Text {
            visible: VoiceService.modalDetail.length > 0
            Layout.fillWidth: true
            text: VoiceService.modalDetail
            color: ThemeService.muted
            font.family: ThemeService.monoFamily
            font.pixelSize: 11
            wrapMode: Text.Wrap
        }

        ColumnLayout {
            Layout.fillWidth: true
            spacing: 4

            Repeater {
                model: VoiceService.modalOptions

                Rectangle {
                    required property int index
                    required property var modelData

                    Layout.fillWidth: true
                    implicitHeight: optRow.implicitHeight + 10
                    readonly property bool selected: index === VoiceService.modalSelected
                    color: selected || optMouse.containsMouse
                        ? ThemeService.withAlpha(ThemeService.accent, 0.22)
                        : ThemeService.withAlpha(ThemeService.panel, 0.65)
                    border.width: 1
                    border.color: selected
                        ? ThemeService.accent
                        : ThemeService.withAlpha(ThemeService.dim, 0.45)

                    RowLayout {
                        id: optRow
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        anchors.leftMargin: 10
                        anchors.rightMargin: 10
                        spacing: 8

                        Text {
                            text: "[" + (index + 1) + "]"
                            color: ThemeService.yellow
                            font.family: ThemeService.monoFamily
                            font.pixelSize: 11
                            font.weight: Font.Bold
                        }

                        Text {
                            Layout.fillWidth: true
                            text: modelData.name || ""
                            color: ThemeService.text
                            font.family: ThemeService.fontFamily
                            font.pixelSize: 12
                            wrapMode: Text.Wrap
                        }
                    }

                    MouseArea {
                        id: optMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onEntered: VoiceService.modalSelected = index
                        onClicked: VoiceService.replyModal(modelData.option_id)
                    }
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            Text {
                text: "1-9 / Enter to confirm · Esc to cancel"
                color: ThemeService.dim
                font.family: ThemeService.fontFamily
                font.pixelSize: 10
            }
            Item { Layout.fillWidth: true }
            Rectangle {
                implicitWidth: cancelLabel.implicitWidth + 14
                implicitHeight: 22
                color: cancelMouse.containsMouse
                    ? ThemeService.withAlpha(ThemeService.red, 0.24)
                    : "transparent"
                border.width: 1
                border.color: ThemeService.withAlpha(ThemeService.red, 0.55)

                Text {
                    id: cancelLabel
                    anchors.centerIn: parent
                    text: "CANCEL"
                    color: ThemeService.red
                    font.family: ThemeService.monoFamily
                    font.pixelSize: 10
                    font.weight: Font.DemiBold
                }

                MouseArea {
                    id: cancelMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: VoiceService.replyModal(null)
                }
            }
        }
    }
}
