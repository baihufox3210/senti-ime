import QtQuick
import SentiManager
import QtQuick.Controls.Basic
import QtQuick.Layouts

Item {
    id: root

    signal notify(string message)

    function activate() {
        wordField.forceActiveFocus()
    }

    function submit() {
        const text = wordField.text.trim()
        if (text.length === 0) {
            wordField.forceActiveFocus()
            return
        }
        if (backend.addWord(zhuyinField.text, text)) {
            root.notify("已新增「" + text + "」")
            wordField.clear()
            zhuyinField.clear()
            wordField.forceActiveFocus()
        }
    }

    ColumnLayout {
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        anchors.horizontalCenter: parent.horizontalCenter
        width: Math.min(parent.width - Theme.gutter * 2, Theme.contentWidth)
        anchors.topMargin: Theme.gutter
        anchors.bottomMargin: 20
        spacing: 0

        PageHeader {
            Layout.fillWidth: true
            title: "個人詞彙"
            subtitle: "打字時學到的詞和自己新增的詞，選字時會優先排在前面。"
        }

        Card {
            Layout.fillWidth: true
            Layout.topMargin: 22
            implicitHeight: addColumn.implicitHeight + 36

            ColumnLayout {
                id: addColumn
                anchors.fill: parent
                anchors.margins: 18
                spacing: 12

                Text {
                    text: "新增詞彙"
                    color: Theme.text
                    font.pixelSize: Theme.sizeHeading
                    font.weight: Font.DemiBold
                }
                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8
                    ImeInput {
                        id: wordField
                        Layout.fillWidth: true
                        Layout.preferredWidth: 2
                        placeholderText: "詞，例如 王小明"
                        onAccepted: root.submit()
                    }
                    ZhuyinField {
                        id: zhuyinField
                        Layout.fillWidth: true
                        Layout.preferredWidth: 3
                        placeholderText: "注音（可留空）"
                        onAccepted: root.submit()
                    }
                    Btn {
                        text: "新增"
                        iconName: "plus"
                        tone: "primary"
                        implicitHeight: Theme.controlHeight + 2
                        enabled: backend.connected && wordField.text.trim().length > 0
                        onClicked: root.submit()
                    }
                }
                Text {
                    Layout.fillWidth: true
                    text: "注音欄依大千鍵位打出符號，打完聲調自動分隔，一聲按空白鍵，例如 ㄨㄤˊ ㄒㄧㄠˇ ㄇㄧㄥˊ。留空時會依詞庫填入最常用的讀音。"
                    color: Theme.textDim
                    font.pixelSize: Theme.sizeCaption
                    lineHeight: 1.3
                    wrapMode: Text.Wrap
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.topMargin: 26
            Layout.bottomMargin: 10
            spacing: 8

            Text {
                text: "已收錄的詞"
                color: Theme.text
                font.pixelSize: Theme.sizeHeading
                font.weight: Font.DemiBold
            }
            Rectangle {
                visible: backend.total > 0
                implicitWidth: countText.implicitWidth + 14
                implicitHeight: 20
                radius: 10
                color: Theme.fill
                Text {
                    id: countText
                    anchors.centerIn: parent
                    text: backend.total
                    color: Theme.textDim
                    font.pixelSize: 11
                    font.weight: Font.DemiBold
                    font.features: { "tnum": 1 }
                }
            }
            Item { Layout.fillWidth: true }
            Btn {
                tone: "ghost"
                iconName: "refresh"
                implicitHeight: 30
                ToolTip.text: "重新整理"
                onClicked: backend.refresh()
            }
        }

        Card {
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.maximumHeight: list.count > 0 ? list.contentHeight + 12 : 280
            Layout.minimumHeight: Math.min(Layout.maximumHeight, 180)
            clip: true

            ListView {
                id: list
                anchors.fill: parent
                anchors.margins: 1
                anchors.topMargin: 5
                anchors.bottomMargin: 5
                model: backend.words
                boundsBehavior: Flickable.StopAtBounds
                ScrollBar.vertical: ScrollBar {}

                delegate: Item {
                    id: row
                    required property var modelData
                    required property int index
                    width: ListView.view.width
                    height: 60

                    HoverHandler { id: hover }

                    Rectangle {
                        anchors.fill: parent
                        anchors.leftMargin: 6
                        anchors.rightMargin: 6
                        radius: Theme.radius
                        color: hover.hovered ? Theme.surfaceHover : "transparent"
                    }

                    RowLayout {
                        anchors.fill: parent
                        anchors.leftMargin: 16
                        anchors.rightMargin: 14
                        spacing: 14

                        Rectangle {
                            implicitWidth: 38
                            implicitHeight: 38
                            radius: 10
                            color: Theme.fill
                            Text {
                                anchors.centerIn: parent
                                text: row.modelData.text.charAt(0)
                                color: Theme.textDim
                                font.pixelSize: 17
                                font.weight: Font.Medium
                            }
                        }
                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 1
                            Text {
                                text: row.modelData.text
                                color: Theme.text
                                font.pixelSize: 15
                                font.weight: Font.Medium
                                elide: Text.ElideRight
                                Layout.fillWidth: true
                            }
                            Text {
                                text: row.modelData.zhuyin
                                color: Theme.textDim
                                font.pixelSize: Theme.sizeCaption
                                elide: Text.ElideRight
                                Layout.fillWidth: true
                            }
                        }
                        Text {
                            text: row.modelData.manual ? "手動新增" : "學到 " + row.modelData.count + " 次"
                            color: Theme.textFaint
                            font.pixelSize: Theme.sizeCaption
                            font.features: { "tnum": 1 }
                        }
                        Btn {
                            text: "忘記"
                            tone: "ghost"
                            implicitHeight: 30
                            onClicked: if (backend.forgetWord(row.modelData.text))
                                root.notify("已忘記「" + row.modelData.text + "」")
                        }
                    }

                    Rectangle {
                        anchors.bottom: parent.bottom
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.leftMargin: 68
                        anchors.rightMargin: 14
                        height: 1
                        color: Theme.separator
                        visible: row.index < list.count - 1 && !hover.hovered
                    }
                }
            }

            ColumnLayout {
                anchors.centerIn: parent
                width: Math.min(parent.width - 48, 320)
                visible: list.count === 0
                spacing: 0

                Rectangle {
                    Layout.alignment: Qt.AlignHCenter
                    implicitWidth: 52
                    implicitHeight: 52
                    radius: 26
                    color: backend.connected ? Theme.accentSoft : Theme.dangerSoft
                    Icon {
                        anchors.centerIn: parent
                        name: backend.connected ? "words" : "alert"
                        size: 24
                        color: backend.connected ? Theme.accent : Theme.danger
                    }
                }
                Text {
                    Layout.alignment: Qt.AlignHCenter
                    Layout.topMargin: 14
                    text: backend.connected ? "還沒有詞彙" : "無法連線到輸入法服務"
                    color: Theme.text
                    font.pixelSize: Theme.sizeHeading
                    font.weight: Font.DemiBold
                }
                Text {
                    Layout.fillWidth: true
                    Layout.topMargin: 6
                    horizontalAlignment: Text.AlignHCenter
                    text: backend.connected ? "在上方新增，或打字時選字組成新詞，就會出現在這裡。"
                                            : "確認 senti-ime-daemon 已啟動後，再按上方的重新整理按鈕。"
                    color: Theme.textDim
                    font.pixelSize: 13
                    wrapMode: Text.Wrap
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.topMargin: 12
            Layout.leftMargin: -14
            Layout.rightMargin: -14
            spacing: 4

            Btn {
                text: "清除所有已學到的詞"
                tone: "ghost"
                enabled: backend.total > 0
                onClicked: learnedDialog.open()
            }
            Item { Layout.fillWidth: true }
            Btn {
                text: "清除全部輸入紀錄"
                iconName: "trash"
                tone: "danger"
                enabled: backend.connected
                onClicked: historyDialog.open()
            }
        }

        Item { Layout.fillHeight: true }
    }

    ConfirmDialog {
        id: learnedDialog
        title: "清除所有已學到的詞？"
        message: "自動學到的詞和手動新增的詞都會被刪除。選字頻率與詞組搭配不受影響。"
        confirmText: "清除"
        onConfirmed: if (backend.forgetLearned()) root.notify("已清除所有已學到的詞")
    }

    ConfirmDialog {
        id: historyDialog
        title: "清除全部輸入紀錄？"
        message: "選字頻率、詞組搭配、已學到的詞與手動新增的詞都會被刪除，無法復原。"
        confirmText: "全部清除"
        onConfirmed: if (backend.clearHistory()) root.notify("已清除全部輸入紀錄")
    }
}
