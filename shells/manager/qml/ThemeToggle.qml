import QtQuick
import SentiManager

Item {
    id: root

    readonly property bool dark: Theme.dark
    readonly property int knob: 24

    implicitWidth: 64
    implicitHeight: 32
    activeFocusOnTab: true

    Accessible.role: Accessible.Button
    Accessible.name: dark ? "切換為淺色模式" : "切換為深色模式"
    Accessible.onPressAction: root.toggle()
    Keys.onSpacePressed: root.toggle()
    Keys.onReturnPressed: root.toggle()

    function toggle() {
        Theme.setMode(Theme.dark ? "light" : "dark")
    }

    TapHandler { onTapped: root.toggle() }
    HoverHandler { id: hover; cursorShape: Qt.PointingHandCursor }

    Rectangle {
        id: track
        anchors.fill: parent
        radius: height / 2
        color: root.dark ? "#262c4a" : "#8fc8ff"
        border.width: root.activeFocus ? 2 : 1
        border.color: root.activeFocus ? Theme.accent : (root.dark ? "#3a4270" : "#6eb2ee")
        clip: true

        Behavior on color { ColorAnimation { duration: 300 } }

        Repeater {
            model: [
                { x: 10, y: 8, s: 3 },
                { x: 21, y: 17, s: 2 },
                { x: 15, y: 22, s: 2 },
                { x: 30, y: 9, s: 2 }
            ]
            delegate: Rectangle {
                required property var modelData
                x: modelData.x
                y: modelData.y
                width: modelData.s
                height: modelData.s
                radius: width / 2
                color: "#ffffff"
                opacity: root.dark ? 0.9 : 0
                scale: root.dark ? 1 : 0.2
                Behavior on opacity { NumberAnimation { duration: 300 } }
                Behavior on scale { NumberAnimation { duration: 300; easing.type: Easing.OutBack } }
            }
        }

        Repeater {
            model: [
                { x: 36, y: 17, w: 16, h: 7 },
                { x: 43, y: 11, w: 12, h: 6 }
            ]
            delegate: Rectangle {
                required property var modelData
                x: root.dark ? modelData.x + 18 : modelData.x
                y: modelData.y
                width: modelData.w
                height: modelData.h
                radius: height / 2
                color: "#ffffff"
                opacity: root.dark ? 0 : 0.85
                Behavior on opacity { NumberAnimation { duration: 300 } }
                Behavior on x { NumberAnimation { duration: 300; easing.type: Easing.OutCubic } }
            }
        }

        Item {
            id: puck
            width: root.knob
            height: root.knob
            y: (parent.height - height) / 2
            x: root.dark ? parent.width - width - 4 : 4
            scale: hover.hovered ? 1.08 : 1
            rotation: root.dark ? 360 : 0

            Behavior on x { NumberAnimation { duration: 360; easing.type: Easing.OutBack; easing.overshoot: 1.2 } }
            Behavior on rotation { NumberAnimation { duration: 520; easing.type: Easing.OutCubic } }
            Behavior on scale { NumberAnimation { duration: 120 } }

            Item {
                anchors.fill: parent
                opacity: root.dark ? 0 : 1
                Behavior on opacity { NumberAnimation { duration: 250 } }

                Repeater {
                    model: 8
                    delegate: Item {
                        required property int index
                        anchors.centerIn: parent
                        rotation: index * 45
                        Rectangle {
                            x: -1
                            y: -12
                            width: 2
                            height: 4
                            radius: 1
                            color: "#ffd24a"
                        }
                    }
                }
                Rectangle {
                    anchors.centerIn: parent
                    width: 14
                    height: 14
                    radius: 7
                    color: "#ffc41f"
                    border.width: 1
                    border.color: "#ffe28a"
                }
            }

            Rectangle {
                anchors.centerIn: parent
                width: 22
                height: 22
                radius: 11
                color: "#eef1fb"
                opacity: root.dark ? 1 : 0
                Behavior on opacity { NumberAnimation { duration: 250 } }

                Rectangle { x: 12; y: 4; width: 6; height: 6; radius: 3; color: "#cfd5ea" }
                Rectangle { x: 5; y: 12; width: 8; height: 8; radius: 4; color: "#cfd5ea" }
                Rectangle { x: 14; y: 14; width: 4; height: 4; radius: 2; color: "#d9deef" }
            }
        }
    }
}
