import QtQuick
import SentiManager
import QtQuick.Controls.Basic
import QtQuick.Layouts

Item {
    id: root

    ListModel { id: messages }

    function activate() {
        input.forceActiveFocus()
    }

    function send() {
        const text = input.text.trim()
        if (text.length === 0) return
        messages.append({ body: text, time: Qt.formatTime(new Date(), "HH:mm") })
        input.clear()
        list.positionViewAtEnd()
    }

    ColumnLayout {
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        anchors.horizontalCenter: parent.horizontalCenter
        width: Math.min(parent.width, Theme.contentWidth + Theme.gutter * 2)
        spacing: 0

        PageHeader {
            Layout.fillWidth: true
            Layout.leftMargin: Theme.gutter
            Layout.rightMargin: Theme.gutter
            Layout.topMargin: Theme.gutter
            title: "輸入測試"
            subtitle: "在下方打字試試輸入法。訊息只留在這個視窗，也不會寫入輸入紀錄。"

            Btn {
                text: "清除"
                tone: "ghost"
                visible: messages.count > 0
                onClicked: messages.clear()
            }
        }

        ListView {
            id: list
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.topMargin: 12
            clip: true
            model: messages
            spacing: 10
            topMargin: Math.max(12, height - contentHeight - 12)
            bottomMargin: 12
            boundsBehavior: Flickable.StopAtBounds
            ScrollBar.vertical: ScrollBar {}
            onCountChanged: Qt.callLater(positionViewAtEnd)

            add: Transition {
                ParallelAnimation {
                    NumberAnimation { property: "opacity"; from: 0; to: 1; duration: 180 }
                    NumberAnimation { property: "scale"; from: 0.92; to: 1; duration: 220; easing.type: Easing.OutBack; easing.overshoot: 1.1 }
                }
            }

            delegate: Item {
                id: msg
                required property string body
                required property string time
                required property int index
                width: ListView.view.width
                height: bubble.height
                transformOrigin: Item.BottomRight

                HoverHandler { id: hover }

                Text {
                    anchors.right: bubble.left
                    anchors.rightMargin: 8
                    anchors.bottom: bubble.bottom
                    text: msg.time
                    color: Theme.textFaint
                    font.pixelSize: 11
                    font.features: { "tnum": 1 }
                    opacity: hover.hovered ? 1 : 0
                    Behavior on opacity { NumberAnimation { duration: 120 } }
                }

                Rectangle {
                    id: bubble
                    anchors.right: parent.right
                    anchors.rightMargin: Theme.gutter
                    width: Math.min(bodyText.implicitWidth, msg.width * 0.66) + 28
                    height: bodyText.implicitHeight + 18
                    radius: 18
                    color: Theme.accent

                    Rectangle {
                        anchors.right: parent.right
                        anchors.bottom: parent.bottom
                        width: 18
                        height: 18
                        radius: 5
                        color: parent.color
                    }

                    Text {
                        id: bodyText
                        x: 14
                        anchors.verticalCenter: parent.verticalCenter
                        width: Math.min(implicitWidth, msg.width * 0.66)
                        text: msg.body
                        color: Theme.accentText
                        font.pixelSize: 15
                        wrapMode: Text.WrapAtWordBoundaryOrAnywhere
                        textFormat: Text.PlainText
                    }
                }

                Btn {
                    anchors.right: bubble.left
                    anchors.rightMargin: 44
                    anchors.verticalCenter: bubble.verticalCenter
                    tone: "ghost"
                    iconName: "close"
                    implicitHeight: 26
                    ToolTip.text: "刪除這則"
                    visible: hover.hovered
                    onClicked: messages.remove(msg.index)
                }
            }

            ColumnLayout {
                anchors.centerIn: parent
                visible: messages.count === 0
                spacing: 0

                Rectangle {
                    Layout.alignment: Qt.AlignHCenter
                    implicitWidth: 52
                    implicitHeight: 52
                    radius: 26
                    color: Theme.accentSoft
                    Icon {
                        anchors.centerIn: parent
                        name: "chat"
                        size: 24
                        color: Theme.accent
                    }
                }
                Text {
                    Layout.alignment: Qt.AlignHCenter
                    Layout.topMargin: 14
                    text: "打一句話試試看"
                    color: Theme.text
                    font.pixelSize: Theme.sizeHeading
                    font.weight: Font.DemiBold
                }
                Text {
                    Layout.alignment: Qt.AlignHCenter
                    Layout.topMargin: 6
                    text: "固定使用 Senti 注音，並以語言模型輔助選字。"
                    color: Theme.textDim
                    font.pixelSize: 13
                }
            }
        }

        Item {
            Layout.fillWidth: true
            implicitHeight: composer.height + Theme.gutter

            Elevated {
                id: composer
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.leftMargin: Theme.gutter
                anchors.rightMargin: Theme.gutter
                height: 52
                radius: 26
                color: Theme.surface
                border.color: Theme.border
                depth: 0.8

                ImeInput {
                    id: input
                    anchors.left: parent.left
                    anchors.right: sendButton.left
                    anchors.verticalCenter: parent.verticalCenter
                    anchors.leftMargin: 10
                    anchors.rightMargin: 6
                    framed: false
                    fontSize: 15
                    placeholderText: "輸入訊息，按 Enter 送出"
                    onAccepted: root.send()
                }

                Btn {
                    id: sendButton
                    anchors.right: parent.right
                    anchors.rightMargin: 8
                    anchors.verticalCenter: parent.verticalCenter
                    implicitHeight: 36
                    tone: "primary"
                    iconName: "send"
                    enabled: input.text.trim().length > 0
                    ToolTip.text: "送出"
                    background: Rectangle {
                        radius: height / 2
                        color: sendButton.base
                    }
                    onClicked: { root.send(); input.forceActiveFocus() }
                }
            }
        }
    }
}
