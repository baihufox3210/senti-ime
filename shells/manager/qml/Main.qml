import QtQuick
import QtCore
import SentiManager
import QtQuick.Controls.Basic
import QtQuick.Layouts

ApplicationWindow {
    id: window

    width: 760
    height: 720
    minimumWidth: 700
    minimumHeight: 520
    visible: true
    title: "Senti 注音"
    color: Theme.bg

    readonly property string themeMode: Theme.mode
    onThemeModeChanged: backend.applyColorScheme(themeMode)
    Component.onCompleted: {
        backend.applyColorScheme(themeMode)
        pages.currentIndex = launch.opened ? 0 : 2
        launch.opened = true
        Qt.callLater(pages.activate)
    }

    readonly property var titles: ["個人詞彙", "語言模型", "輸入測試"]

    Settings {
        id: launch
        category: "startup"
        property bool opened: false
    }

    function toast(message) {
        toastText.text = message
        toastBox.opacity = 1
        toastTimer.restart()
    }

    Connections {
        target: backend
        function onFailed(message) { window.toast(message.length > 0 ? message : "操作失敗") }
    }

    Rectangle {
        id: sidebar
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        anchors.left: parent.left
        width: Math.max(92, Math.round(window.width * 0.11))
        color: Theme.surface

        Rectangle {
            anchors.right: parent.right
            width: 1
            height: parent.height
            color: Theme.border
        }

        ColumnLayout {
            anchors.fill: parent
            anchors.margins: 8
            anchors.rightMargin: 9
            spacing: 4

            Text {
                text: "Senti 注音"
                color: Theme.text
                font.bold: true
                font.pixelSize: 13
                Layout.leftMargin: 4
                Layout.topMargin: 4
                Layout.bottomMargin: 12
            }

            Repeater {
                model: window.titles
                delegate: Rectangle {
                    id: item
                    required property string modelData
                    required property int index
                    readonly property bool current: pages.currentIndex === index
                    Layout.fillWidth: true
                    implicitHeight: 38
                    radius: Theme.radius
                    color: current ? Theme.surfaceHover : (hover.hovered ? Theme.bg : "transparent")

                    HoverHandler { id: hover }
                    TapHandler { onTapped: pages.currentIndex = item.index }

                    Rectangle {
                        visible: item.current
                        anchors.left: parent.left
                        anchors.verticalCenter: parent.verticalCenter
                        width: 3
                        height: 16
                        radius: 2
                        color: Theme.accent
                    }
                    Text {
                        anchors.left: parent.left
                        anchors.leftMargin: 12
                        anchors.verticalCenter: parent.verticalCenter
                        text: item.modelData
                        color: item.current ? Theme.text : Theme.textDim
                        font.bold: item.current
                    }
                }
            }

            Item { Layout.fillHeight: true }
        }
    }

    Rectangle {
        id: topBar
        anchors.top: parent.top
        anchors.left: sidebar.right
        anchors.right: parent.right
        height: 52
        color: Theme.bg

        Rectangle {
            anchors.bottom: parent.bottom
            width: parent.width
            height: 1
            color: Theme.border
        }

        Text {
            anchors.left: parent.left
            anchors.leftMargin: Theme.pad
            anchors.verticalCenter: parent.verticalCenter
            text: window.titles[pages.currentIndex]
            color: Theme.text
            font.bold: true
            font.pixelSize: 15
        }

        ThemeToggle {
            anchors.right: parent.right
            anchors.rightMargin: Theme.pad
            anchors.verticalCenter: parent.verticalCenter
        }
    }

    StackLayout {
        id: pages
        anchors.top: topBar.bottom
        anchors.bottom: parent.bottom
        anchors.left: sidebar.right
        anchors.right: parent.right

        function activate() {
            const page = children[currentIndex]
            if (page) page.activate()
        }

        onCurrentIndexChanged: Qt.callLater(activate)

        WordsPage { onNotify: message => window.toast(message) }
        ModelsPage { onNotify: message => window.toast(message) }
        TestPage {}
    }

    Rectangle {
        id: toastBox
        anchors.horizontalCenter: pages.horizontalCenter
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 80
        width: Math.min(toastText.implicitWidth + 32, pages.width - 32)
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
