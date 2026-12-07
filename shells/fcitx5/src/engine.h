#pragma once

#include "ime_client.h"

#include <fcitx-config/configuration.h>
#include <fcitx-config/option.h>
#include <fcitx-utils/event.h>
#include <fcitx-utils/handlertable.h>
#include <fcitx/addoninstance.h>
#include <fcitx/event.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputmethodengine.h>
#include <fcitx/instance.h>
#include <fcitx/text.h>

#include <map>
#include <memory>
#include <optional>
#include <string>
#include <unordered_map>
#include <vector>

FCITX_CONFIGURATION(SentiImeConfig,
    fcitx::Option<bool> similarSounds{this, "SimilarSounds", "模糊音（ㄣ／ㄥ、ㄢ／ㄤ 等）", true};
    fcitx::Option<bool> wrongTones{this, "WrongTones", "容許聲調打錯", true};
    fcitx::Option<bool> typoFixing{this, "TypoFixing", "鍵盤鄰近鍵容錯（按到隔壁鍵時自動修正）", false};);

class SentiImeEngine : public fcitx::InputMethodEngineV2 {
public:
    explicit SentiImeEngine(fcitx::Instance *instance);
    ~SentiImeEngine() override;

    void activate(const fcitx::InputMethodEntry &entry, fcitx::InputContextEvent &event) override;
    void deactivate(const fcitx::InputMethodEntry &entry, fcitx::InputContextEvent &event) override;
    void keyEvent(const fcitx::InputMethodEntry &entry, fcitx::KeyEvent &keyEvent) override;
    void reset(const fcitx::InputMethodEntry &entry, fcitx::InputContextEvent &event) override;

    const fcitx::Configuration *getConfig() const override { return &config_; }
    void setConfig(const fcitx::RawConfig &raw) override;
    void reloadConfig() override;

    void selectCandidate(fcitx::InputContext *ic, int index);

private:
    uint64_t idFor(fcitx::InputContext *ic);
    std::optional<uint64_t> knownId(fcitx::InputContext *ic) const;
    void forget(fcitx::InputContext *ic);
    fcitx::InputContext *find(uint64_t id);
    void sendSurrounding(fcitx::InputContext *ic, uint64_t id);
    void apply();
    void watchFd();
    void notify(const std::string &text);
    static void onAction(void *user, const ImeAction *a);

    fcitx::Instance *instance_;
    SentiImeConfig config_;
    ImeClient *client_;
    int watchedFd_ = -1;
    uint64_t nextId_ = 1;
    std::unique_ptr<fcitx::EventSourceIO> ioEvent_;
    std::vector<std::unique_ptr<fcitx::HandlerTableEntry<fcitx::EventHandler>>> watchers_;
    std::map<fcitx::ICUUID, uint64_t> ids_;
    std::unordered_map<uint64_t, fcitx::ICUUID> uuids_;

    fcitx::Text preedit_;
    uint32_t preeditCursor_ = 0;
    std::vector<std::string> cands_;
    uint32_t candSel_ = 0;
};
