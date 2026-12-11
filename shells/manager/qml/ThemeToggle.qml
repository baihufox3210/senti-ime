import QtQuick
import SentiManager

Rectangle {
    id: root

    readonly property var options: [
        { mode: "light", icon: "sun", label: "淺色" },
        { mode: "dark", icon: "moon", label: "深色" },
        { mode: "system", icon: "monitor", label: "跟隨系統" }
    ]
    readonly property int current: Math.max(0, options.findIndex(o => o.mode === Theme.mode))

    implicitHeight: 32
    radius: Theme.radius
    color: Theme.fill

    Rectangle {
        width: (root.width - 4) / root.options.length
        height: root.height - 4
        y: 2
        x: 2 + root.current * width
        radius: Theme.radius - 2
        color: Theme.dark ? Theme.fillHover : Theme.surface
        border.width: Theme.dark ? 0 : 1
        border.color: Theme.border

        Behavior on x { NumberAnimation { duration: 220; easing.type: Easing.OutCubic } }
    }

    Row {
        anchors.fill: parent
        anchors.margins: 2

        Repeater {
            model: root.options
            delegate: Item {
                id: seg
                required property var modelData
                required property int index
                readonly property bool selected: root.current === index
                width: parent.width / root.options.length
                height: parent.height
                activeFocusOnTab: true

                Accessible.role: Accessible.RadioButton
                Accessible.name: modelData.label
                Accessible.checked: selected
                Accessible.onPressAction: Theme.setMode(modelData.mode)
                Keys.onSpacePressed: Theme.setMode(modelData.mode)
                Keys.onReturnPressed: Theme.setMode(modelData.mode)

                HoverHandler { id: hover; cursorShape: Qt.PointingHandCursor }
                TapHandler { onTapped: Theme.setMode(seg.modelData.mode) }

                Icon {
                    anchors.centerIn: parent
                    name: seg.modelData.icon
                    size: 16
                    color: seg.selected || hover.hovered ? Theme.text : Theme.textFaint
                }

                Rectangle {
                    anchors.fill: parent
                    radius: Theme.radius - 2
                    color: "transparent"
                    border.width: 2
                    border.color: Theme.alpha(Theme.accent, 0.55)
                    visible: seg.activeFocus
                }
            }
        }
    }
}
