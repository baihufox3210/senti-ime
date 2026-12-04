import QtQuick
import SentiManager
import QtQuick.Controls.Basic
import QtQuick.Layouts

Item {
    id: root

    ListModel { id: messages }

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
                text: "在下方輸入框打字，確認輸入法運作正常。訊息只存在這個視窗，關閉就消失。"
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

                Field {
                    id: input
                    Layout.fillWidth: true
                    placeholderText: "輸入訊息，按 Enter 送出"
                    inputMethodHints: skipRecord.checked ? Qt.ImhSensitiveData : Qt.ImhNone
                    onAccepted: root.send()
                    Component.onCompleted: forceActiveFocus()
                }
                CheckBox {
                    id: skipRecord
                    text: "測試時不記錄到輸入紀錄（同時會略過語言模型）"
                    padding: 0
                    font.pixelSize: 12
                    indicator: Rectangle {
                        implicitWidth: 18
                        implicitHeight: 18
                        y: (skipRecord.height - height) / 2
                        radius: 4
                        color: skipRecord.checked ? Theme.accent : Theme.surface
                        border.color: skipRecord.checked || skipRecord.visualFocus ? Theme.accent : Theme.border
                        Text {
                            anchors.centerIn: parent
                            text: "✓"
                            visible: skipRecord.checked
                            color: Theme.accentText
                            font.pixelSize: 12
                            font.bold: true
                        }
                    }
                    contentItem: Text {
                        text: skipRecord.text
                        font: skipRecord.font
                        color: Theme.textDim
                        leftPadding: skipRecord.indicator.width + 8
                        verticalAlignment: Text.AlignVCenter
                    }
                }
            }
        }
    }
}
