import QtQuick
import SentiManager
import QtQuick.Controls.Basic
import QtQuick.Layouts

ApplicationWindow {
    id: window

    width: 560
    height: 720
    minimumWidth: 440
    minimumHeight: 520
    visible: true
    title: "Senti 注音"
    color: Theme.bg

    function toast(message) {
        toastText.text = message
        toastBox.opacity = 1
        toastTimer.restart()
    }

    Connections {
        target: backend
        function onFailed(message) { window.toast(message.length > 0 ? message : "操作失敗") }
    }

    header: Rectangle {
        implicitHeight: 52
        color: Theme.bg

        Rectangle {
            anchors.bottom: parent.bottom
            width: parent.width
            height: 1
            color: Theme.border
        }

        RowLayout {
            anchors.fill: parent
            anchors.leftMargin: Theme.pad
            anchors.rightMargin: Theme.pad
            spacing: 4

            Repeater {
                model: ["個人詞彙", "輸入測試"]
                delegate: Item {
                    id: tab
                    required property string modelData
                    required property int index
                    readonly property bool current: pages.currentIndex === index
                    implicitWidth: label.implicitWidth + 28
                    Layout.fillHeight: true

                    Text {
                        id: label
                        anchors.centerIn: parent
                        text: tab.modelData
                        color: tab.current ? Theme.text : Theme.textDim
                        font.bold: tab.current
                    }
                    Rectangle {
                        anchors.bottom: parent.bottom
                        width: parent.width
                        height: 2
                        color: Theme.accent
                        visible: tab.current
                    }
                    TapHandler { onTapped: pages.currentIndex = tab.index }
                }
            }
            Item { Layout.fillWidth: true }
        }
    }

    StackLayout {
        id: pages
        anchors.fill: parent

        WordsPage { onNotify: message => window.toast(message) }
        TestPage {}
    }

    Rectangle {
        id: toastBox
        anchors.horizontalCenter: parent.horizontalCenter
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 80
        width: Math.min(toastText.implicitWidth + 32, parent.width - 32)
        height: 38
        radius: 19
        color: Theme.text
        opacity: 0
        visible: opacity > 0

        Behavior on opacity { NumberAnimation { duration: 150 } }

        Text {
            id: toastText
            anchors.centerIn: parent
            width: parent.width - 24
            horizontalAlignment: Text.AlignHCenter
            elide: Text.ElideRight
            color: Theme.bg
        }
        Timer {
            id: toastTimer
            interval: 2500
            onTriggered: toastBox.opacity = 0
        }
    }
}
