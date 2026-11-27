import QtQuick
import QtQuick.Layouts

Item {
    id: root

    ListView {
        id: listView
        anchors.fill: parent
        clip: true
        spacing: 6
        boundsBehavior: Flickable.StopAtBounds
        model: VoiceService.transcriptModel

        property bool stickToBottom: true

        onContentYChanged: {
            if (moving || dragging || flicking) {
                stickToBottom = atYEnd || (contentHeight - (contentY + height) < 28)
            }
        }

        onCountChanged: {
            if (stickToBottom)
                Qt.callLater(() => listView.positionViewAtEnd())
        }

        onContentHeightChanged: {
            if (stickToBottom)
                Qt.callLater(() => listView.positionViewAtEnd())
        }

        delegate: Item {
            id: rowRoot
            required property int index
            required property string role
            required property string entryText
            required property bool streaming

            width: listView.width
            height: rowCard.implicitHeight

            readonly property bool isTool: role === "tool"
            readonly property bool isSystem: role === "system"
            readonly property bool isUser: role === "user"
            readonly property bool isAssistant: role === "assistant"
            property bool copiedRecently: false

            readonly property color stripeColor: {
                if (isUser) return ThemeService.accent
                if (isAssistant) return ThemeService.purple
                if (isTool) return ThemeService.cyan
                return ThemeService.dim
            }

            Timer {
                id: copyResetTimer
                interval: 1200
                repeat: false
                onTriggered: rowRoot.copiedRecently = false
            }

            Rectangle {
                id: rowCard
                width: parent.width
                implicitHeight: isTool || isSystem
                    ? compactRow.implicitHeight + 8
                    : messageCol.implicitHeight + 16
                color: isUser
                    ? ThemeService.withAlpha(ThemeService.accent, 0.10)
                    : (isAssistant
                        ? ThemeService.withAlpha(ThemeService.panelAlt, 0.78)
                        : ThemeService.withAlpha(ThemeService.panelAlt, 0.42))
                border.width: 1
                border.color: ThemeService.withAlpha(rowRoot.stripeColor, isTool || isSystem ? 0.18 : 0.30)

                Rectangle {
                    width: 2
                    anchors.top: parent.top
                    anchors.bottom: parent.bottom
                    anchors.left: parent.left
                    color: rowRoot.stripeColor
                }

                RowLayout {
                    id: compactRow
                    visible: rowRoot.isTool || rowRoot.isSystem
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    anchors.leftMargin: 10
                    anchors.rightMargin: 10
                    spacing: 8

                    Text {
                        text: rowRoot.isTool ? "⚙" : "·"
                        color: rowRoot.isTool ? ThemeService.cyan : ThemeService.muted
                        font.family: ThemeService.monoFamily
                        font.pixelSize: 11
                    }

                    Text {
                        Layout.fillWidth: true
                        text: rowRoot.entryText
                        color: rowRoot.isTool ? ThemeService.muted : ThemeService.dim
                        font.family: rowRoot.isTool ? ThemeService.monoFamily : ThemeService.fontFamily
                        font.pixelSize: 11
                        elide: Text.ElideRight
                    }
                }

                ColumnLayout {
                    id: messageCol
                    visible: !rowRoot.isTool && !rowRoot.isSystem
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.top
                    anchors.leftMargin: 12
                    anchors.rightMargin: 10
                    anchors.topMargin: 8
                    spacing: 4

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 6

                        Text {
                            text: rowRoot.isUser ? "YOU" : "CIEL"
                            color: rowRoot.stripeColor
                            font.family: ThemeService.fontFamily
                            font.pixelSize: 10
                            font.weight: Font.Bold
                            font.letterSpacing: 0.8
                        }

                        Text {
                            visible: rowRoot.streaming
                            text: "● LIVE"
                            color: ThemeService.cyan
                            font.family: ThemeService.monoFamily
                            font.pixelSize: 10
                        }

                        Item { Layout.fillWidth: true }

                        Rectangle {
                            visible: rowRoot.isAssistant && rowRoot.entryText.length > 0
                            implicitWidth: copyLabel.implicitWidth + 12
                            implicitHeight: 18
                            color: copyArea.containsMouse
                                ? ThemeService.withAlpha(ThemeService.accent, 0.22)
                                : ThemeService.withAlpha(ThemeService.panel, 0.65)
                            border.width: 1
                            border.color: ThemeService.withAlpha(ThemeService.dim, 0.45)

                            Text {
                                id: copyLabel
                                anchors.centerIn: parent
                                text: rowRoot.copiedRecently ? "✓ COPIED" : "COPY"
                                color: rowRoot.copiedRecently ? ThemeService.green : ThemeService.muted
                                font.family: ThemeService.monoFamily
                                font.pixelSize: 9
                                font.weight: Font.DemiBold
                            }

                            MouseArea {
                                id: copyArea
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: {
                                    VoiceService.copyText(rowRoot.entryText)
                                    rowRoot.copiedRecently = true
                                    copyResetTimer.restart()
                                }
                            }
                        }
                    }

                    TextEdit {
                        Layout.fillWidth: true
                        text: rowRoot.entryText
                        readOnly: true
                        selectByMouse: true
                        wrapMode: TextEdit.Wrap
                        color: ThemeService.text
                        selectionColor: ThemeService.accent
                        selectedTextColor: ThemeService.panelAlt
                        font.family: ThemeService.fontFamily
                        font.pixelSize: 13
                    }
                }
            }
        }
    }

    Column {
        anchors.centerIn: parent
        spacing: 6
        visible: listView.count === 0

        Text {
            anchors.horizontalCenter: parent.horizontalCenter
            text: "Ready for voice or text"
            color: ThemeService.muted
            font.family: ThemeService.fontFamily
            font.pixelSize: 13
            font.weight: Font.Medium
        }

        Text {
            anchors.horizontalCenter: parent.horizontalCenter
            text: "Speak naturally (VAD) · Hold Super+Shift+A for instant PTT"
            color: ThemeService.dim
            font.family: ThemeService.fontFamily
            font.pixelSize: 11
        }
    }
}
