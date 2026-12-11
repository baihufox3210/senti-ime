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
        anchors.fill: parent
        spacing: 0

        RowLayout {
            Layout.fillWidth: true
            Layout.margins: Theme.pad
            Layout.bottomMargin: 8
            Text {
                text: "在下方輸入框打字，試試輸入法的行為。訊息只存在這個視窗，關閉就消失。"
                color: Theme.textDim
                font.pixelSize: 12
                wrapMode: Text.Wrap
                Layout.fillWidth: true
            }
            Btn {
                text: "清除全部"
                enabled: messages.count > 0
                onClicked: messages.clear()
            }
        }

        ListView {
            id: list
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            model: messages
            spacing: 2
            boundsBehavior: Flickable.StopAtBounds
            ScrollBar.vertical: ScrollBar {}
            onCountChanged: Qt.callLater(positionViewAtEnd)

            delegate: Rectangle {
                id: msg
                required property string body
                required property string time
                required property int index
                width: ListView.view.width
                height: content.implicitHeight + 14
                color: hover.hovered ? Theme.surfaceHover : "transparent"

                HoverHandler { id: hover }

                ColumnLayout {
                    id: content
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    anchors.leftMargin: Theme.pad
                    anchors.rightMargin: Theme.pad + 40
                    spacing: 0
                    Text {
                        text: msg.time
                        color: Theme.textDim
                        font.pixelSize: 11
                    }
                    Text {
                        text: msg.body
                        color: Theme.text
                        font.pixelSize: 15
                        wrapMode: Text.WrapAtWordBoundaryOrAnywhere
                        textFormat: Text.PlainText
                        Layout.fillWidth: true
                    }
                }

                Btn {
                    anchors.right: parent.right
                    anchors.rightMargin: 8
                    anchors.top: parent.top
                    anchors.topMargin: 4
                    implicitHeight: 28
                    text: "✕"
                    visible: hover.hovered
                    onClicked: messages.remove(msg.index)
                }
            }

            Text {
                anchors.centerIn: parent
                visible: messages.count === 0
                text: "還沒有訊息"
                color: Theme.textDim
            }
        }

        Rectangle {
            Layout.fillWidth: true
            implicitHeight: bar.implicitHeight + Theme.pad * 2
            color: Theme.bg

            Rectangle {
                width: parent.width
                height: 1
                color: Theme.border
            }

            ColumnLayout {
                id: bar
                anchors.fill: parent
                anchors.margins: Theme.pad
                spacing: 8

                ImeInput {
                    id: input
                    Layout.fillWidth: true
                    placeholderText: "輸入訊息，按 Enter 送出"
                    onAccepted: root.send()
                }
                Text {
                    Layout.fillWidth: true
                    text: "固定使用 Senti 注音，會用語言模型輔助，但這裡的輸入不會寫入紀錄。"
                    color: Theme.textDim
                    font.pixelSize: 12
                    wrapMode: Text.Wrap
                }
            }
        }
    }
}
