import QtQuick

Item {
    id: root
    implicitWidth: 68
    implicitHeight: 22

    property int barCount: 12
    property real phase: 0.0
    property var levels: [0.12, 0.12, 0.12, 0.12, 0.12, 0.12, 0.12, 0.12, 0.12, 0.12, 0.12, 0.12]

    readonly property color barColor: ThemeService.statusColor(VoiceService.status)

    Timer {
        interval: 35
        repeat: true
        running: VoiceService.status !== "muted"
        onTriggered: {
            root.phase = (root.phase + 0.34) % (Math.PI * 20)
            const st = VoiceService.status
            const next = []
            const center = (root.barCount - 1) / 2.0
            const gain = Math.min(1.0, Math.pow(Math.min(1.0, VoiceService.rms * 7.5), 0.72))

            for (let i = 0; i < root.barCount; i++) {
                const dist = 1.0 - Math.abs(i - center) / (center + 0.8)
                let target = 0.14
                if (st === "speaking") {
                    const wave = 0.5 + 0.5 * Math.sin(root.phase * 1.9 + i * 0.75)
                    const wave2 = 0.5 + 0.5 * Math.cos(root.phase * 1.1 - i * 0.5)
                    target = 0.22 + 0.76 * dist * (0.55 * wave + 0.45 * wave2)
                } else if (st === "thinking" || st === "transcribing" || st === "starting") {
                    const pulse = 0.5 + 0.5 * Math.sin(root.phase * 1.3 - i * 0.55)
                    target = 0.16 + 0.54 * pulse * (0.5 + 0.5 * dist)
                } else {
                    const flutter = 0.82 + 0.18 * Math.sin(root.phase * 2.3 + i * 1.1)
                    const base = st === "hearing_speech" || st === "recording_ptt" ? 0.22 : 0.13
                    target = Math.min(1.0, base + gain * (0.45 + 0.65 * dist) * flutter)
                }
                const prev = root.levels[i] !== undefined ? root.levels[i] : 0.14
                const alpha = target > prev ? 0.55 : 0.28
                next.push(prev + (target - prev) * alpha)
            }
            root.levels = next
        }
    }

    Row {
        anchors.centerIn: parent
        spacing: 3

        Repeater {
            model: root.barCount

            Rectangle {
                required property int index
                width: 2.5
                readonly property real lvl: VoiceService.status === "muted"
                    ? 0.10
                    : (root.levels[index] !== undefined ? root.levels[index] : 0.14)
                height: Math.max(2, Math.round(root.height * lvl))
                anchors.verticalCenter: parent.verticalCenter
                color: root.barColor
                opacity: VoiceService.status === "muted" ? 0.45 : (0.65 + 0.35 * lvl)
            }
        }
    }
}
