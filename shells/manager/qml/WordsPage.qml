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
        anchors.fill: parent
        anchors.margins: Theme.pad
        spacing: 12

        Rectangle {
            Layout.fillWidth: true
            implicitHeight: addColumn.implicitHeight + Theme.pad * 2
            radius: Theme.radius + 2
            color: Theme.surface
            border.color: Theme.border

            ColumnLayout {
                id: addColumn
                anchors.fill: parent
                anchors.margins: Theme.pad
                spacing: 8

                Text {
                    text: "新增詞彙"
                    color: Theme.text
                    font.bold: true
                }
                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8
                    ImeInput {
                        id: wordField
                        Layout.fillWidth: true
                        Layout.preferredWidth: 2
                        placeholderText: "詞（例如 王小明）"
                        onAccepted: root.submit()
                    }
                    ZhuyinField {
                        id: zhuyinField
                        Layout.fillWidth: true
                        Layout.preferredWidth: 3
                        placeholderText: "注音（可留空，直接用注音鍵盤輸入）"
                        onAccepted: root.submit()
                    }
                    Btn {
                        text: "新增"
                        tone: "primary"
                        enabled: backend.connected && wordField.text.trim().length > 0
                        onClicked: root.submit()
                    }
                }
                Text {
                    Layout.fillWidth: true
                    text: "注音欄依大千鍵位直接打出注音符號，打完聲調會自動分隔，一聲按空白鍵，例如 ㄨㄤˊ ㄒㄧㄠˇ ㄇㄧㄥˊ。留空時依詞庫自動填入最常用的讀音。"
                    color: Theme.textDim
                    font.pixelSize: 12
                    wrapMode: Text.Wrap
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            Text {
                text: "個人詞彙"
                color: Theme.text
                font.bold: true
            }
            Text {
                text: backend.total > 0 ? backend.total + " 個" : ""
                color: Theme.textDim
            }
            Item { Layout.fillWidth: true }
            Btn {
                text: "重新整理"
                onClicked: backend.refresh()
            }
        }

        Rectangle {
            Layout.fillWidth: true
            Layout.fillHeight: true
            radius: Theme.radius + 2
            color: Theme.surface
            border.color: Theme.border
            clip: true

            ListView {
                id: list
                anchors.fill: parent
                anchors.margins: 1
                model: backend.words
                boundsBehavior: Flickable.StopAtBounds
                ScrollBar.vertical: ScrollBar {}

                delegate: Rectangle {
                    id: row
                    required property var modelData
                    required property int index
                    width: ListView.view.width - (list.ScrollBar.vertical.visible ? 10 : 0)
                    height: 52
                    color: hover.hovered ? Theme.surfaceHover : "transparent"

                    HoverHandler { id: hover }

                    RowLayout {
                        anchors.fill: parent
                        anchors.leftMargin: 14
                        anchors.rightMargin: 8
                        spacing: 12

                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 0
                            Text {
                                text: row.modelData.text
                                color: Theme.text
                                font.pixelSize: 16
                                elide: Text.ElideRight
                                Layout.fillWidth: true
                            }
                            Text {
                                text: row.modelData.zhuyin
                                color: Theme.textDim
                                font.pixelSize: 12
                                elide: Text.ElideRight
                                Layout.fillWidth: true
                            }
                        }
                        Rectangle {
                            implicitWidth: tag.implicitWidth + 14
                            implicitHeight: 22
                            radius: 11
                            color: "transparent"
                            border.color: row.modelData.manual ? Theme.accent : Theme.border
                            Text {
                                id: tag
                                anchors.centerIn: parent
                                text: row.modelData.manual ? "手動" : "學到 " + row.modelData.count + " 次"
                                color: row.modelData.manual ? Theme.accent : Theme.textDim
                                font.pixelSize: 11
                            }
                        }
                        Btn {
                            text: "忘記"
                            onClicked: if (backend.forgetWord(row.modelData.text))
                                root.notify("已忘記「" + row.modelData.text + "」")
                        }
                    }

                    Rectangle {
                        anchors.bottom: parent.bottom
                        width: parent.width
                        height: 1
                        color: Theme.border
                        visible: row.index < list.count - 1
                    }
                }
            }

            ColumnLayout {
                anchors.centerIn: parent
                visible: list.count === 0
                spacing: 4
                Text {
                    Layout.alignment: Qt.AlignHCenter
                    text: backend.connected ? "還沒有學到或新增的詞" : "無法連線到輸入法服務"
                    color: Theme.text
                }
                Text {
                    Layout.alignment: Qt.AlignHCenter
                    text: backend.connected ? "打字時選字組成的新詞會自動出現在這裡"
                                            : "請確認 senti-ime-daemon 已啟動，再按「重新整理」"
                    color: Theme.textDim
                    font.pixelSize: 12
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: 8
            Btn {
                text: "清除所有已學到的詞"
                enabled: backend.total > 0
                onClicked: learnedDialog.open()
            }
            Item { Layout.fillWidth: true }
            Btn {
                text: "清除全部輸入紀錄"
                tone: "danger"
                enabled: backend.connected
                onClicked: historyDialog.open()
            }
        }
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
