import QtQuick
import QtCore
import SentiManager
import QtQuick.Controls.Basic
import QtQuick.Layouts

ApplicationWindow {
    id: window

    width: 900
    height: 720
    minimumWidth: 720
    minimumHeight: 540
    visible: true
    title: "Senti 注音"
    color: Theme.bg
    font.pixelSize: Theme.sizeBody

    readonly property string themeMode: Theme.mode
    onThemeModeChanged: backend.applyColorScheme(themeMode)
    Component.onCompleted: {
        backend.applyColorScheme(themeMode)
        pages.currentIndex = launch.opened ? 0 : 2
        launch.opened = true
        Qt.callLater(pages.activate)
    }

    readonly property var sections: [
        { title: "個人詞彙", icon: "words" },
        { title: "語言模型", icon: "model" },
        { title: "輸入測試", icon: "keyboard" }
    ]
    readonly property bool online: backend.connected || models.connected

    Settings {
        id: launch
        category: "startup"
        property bool opened: false
    }

    function toast(message, error) {
        toastText.text = message
        toastBox.error = error === true
        toastBox.shown = true
        toastTimer.restart()
    }

    Connections {
        target: backend
        function onFailed(message) { window.toast(message.length > 0 ? message : "操作失敗", true) }
    }

    Rectangle {
        id: sidebar
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        anchors.left: parent.left
        width: 216
        color: Theme.sidebar

        Rectangle {
            anchors.right: parent.right
            width: 1
            height: parent.height
            color: Theme.border
        }

        ColumnLayout {
            anchors.fill: parent
            anchors.margins: 12
            anchors.rightMargin: 13
            spacing: 2

            RowLayout {
                Layout.fillWidth: true
                Layout.leftMargin: 6
                Layout.topMargin: 8
                Layout.bottomMargin: 20
                spacing: 10

                Logo { size: 32 }
                ColumnLayout {
                    spacing: 0
                    Text {
                        text: "Senti 注音"
                        color: Theme.text
                        font.pixelSize: Theme.sizeHeading
                        font.weight: Font.DemiBold
                    }
                    Text {
                        text: "輸入法設定"
                        color: Theme.textDim
                        font.pixelSize: Theme.sizeCaption
                    }
                }
            }

            Repeater {
                model: window.sections
                delegate: Item {
                    id: item
                    required property var modelData
                    required property int index
                    readonly property bool current: pages.currentIndex === index
                    Layout.fillWidth: true
                    implicitHeight: 36
                    activeFocusOnTab: true

                    Accessible.role: Accessible.PageTab
                    Accessible.name: modelData.title
                    Accessible.onPressAction: pages.currentIndex = index
                    Keys.onSpacePressed: pages.currentIndex = index
                    Keys.onReturnPressed: pages.currentIndex = index

                    HoverHandler { id: hover; cursorShape: Qt.PointingHandCursor }
                    TapHandler { onTapped: pages.currentIndex = item.index }

                    Rectangle {
                        anchors.fill: parent
                        radius: Theme.radius
                        color: item.current ? Theme.accentSoft
                               : hover.hovered ? Theme.alpha(Theme.text, 0.05) : "transparent"
                        border.width: item.activeFocus ? 2 : 0
                        border.color: Theme.alpha(Theme.accent, 0.55)
                        Behavior on color { ColorAnimation { duration: 120 } }
                    }

                    RowLayout {
                        anchors.fill: parent
                        anchors.leftMargin: 10
                        anchors.rightMargin: 10
                        spacing: 10

                        Icon {
                            name: item.modelData.icon
                            size: 18
                            color: item.current ? Theme.accent : Theme.textDim
                        }
                        Text {
                            Layout.fillWidth: true
                            text: item.modelData.title
                            color: item.current ? Theme.text : Theme.textDim
                            font.pixelSize: Theme.sizeBody
                            font.weight: item.current ? Font.DemiBold : Font.Normal
                        }
                    }
                }
            }

            Item { Layout.fillHeight: true }

            RowLayout {
                Layout.fillWidth: true
                Layout.leftMargin: 8
                Layout.bottomMargin: 10
                spacing: 8

                Rectangle {
                    implicitWidth: 8
                    implicitHeight: 8
                    radius: 4
                    color: window.online ? Theme.success : Theme.danger

                    Rectangle {
                        anchors.centerIn: parent
                        width: 16
                        height: 16
                        radius: 8
                        color: parent.color
                        opacity: 0.18
                    }
                }
                Text {
                    Layout.fillWidth: true
                    text: window.online ? "輸入法服務執行中" : "輸入法服務未連線"
                    color: Theme.textDim
                    font.pixelSize: Theme.sizeCaption
                    elide: Text.ElideRight
                }
            }

            ThemeToggle { Layout.fillWidth: true }
        }
    }

    StackLayout {
        id: pages
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        anchors.left: sidebar.right
        anchors.right: parent.right

        function activate() {
            const page = children[currentIndex]
            if (page) page.activate()
        }

        onCurrentIndexChanged: Qt.callLater(activate)

        WordsPage { onNotify: message => window.toast(message) }
        ModelsPage {
            onNotify: message => window.toast(message)
            onFailure: message => window.toast(message, true)
        }
        TestPage {}
    }

    Elevated {
        id: toastBox
        property bool shown: false
        property bool error: false
        anchors.horizontalCenter: pages.horizontalCenter
        anchors.bottom: parent.bottom
        anchors.bottomMargin: (pages.currentIndex === 2 ? 96 : 28) - (shown ? 0 : 12)
        width: Math.min(toastRow.implicitWidth + 36, pages.width - 48)
        height: 40
        radius: Theme.radius
        color: Theme.dark ? Theme.raised : Theme.brandInk
        border.width: Theme.dark ? 1 : 0
        depth: 1.4
        opacity: shown ? 1 : 0
        visible: opacity > 0

        Behavior on opacity { NumberAnimation { duration: 180; easing.type: Easing.OutCubic } }
        Behavior on anchors.bottomMargin { NumberAnimation { duration: 220; easing.type: Easing.OutCubic } }

        Row {
            id: toastRow
            anchors.centerIn: parent
            spacing: 8

            Icon {
                anchors.verticalCenter: parent.verticalCenter
                name: toastBox.error ? "alert" : "check"
                size: 16
                weight: 1.6
                color: toastBox.error ? "#ff8a8a" : Theme.brandBlue
            }
            Text {
                id: toastText
                anchors.verticalCenter: parent.verticalCenter
                width: Math.min(implicitWidth, pages.width - 100)
                elide: Text.ElideRight
                color: Theme.dark ? Theme.text : "#f3f6fb"
                font.pixelSize: 13
                font.weight: Font.Medium
            }
        }
        Timer {
            id: toastTimer
            interval: 2600
            onTriggered: toastBox.shown = false
        }
    }
}
