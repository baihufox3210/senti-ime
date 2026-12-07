#include "engine.h"

#include <fcitx-utils/capabilityflags.h>
#include <fcitx-utils/keysym.h>
#include <fcitx/addonfactory.h>
#include <fcitx/addonmanager.h>
#include <fcitx/candidatelist.h>
#include <fcitx/inputcontextmanager.h>
#include <fcitx/inputpanel.h>
#include <fcitx/userinterface.h>
#include <notifications_public.h>

#include <algorithm>
#include <cctype>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <utility>

namespace {

constexpr int kPageSize = 9;
constexpr int kMinCandidateColumns = 6;

int displayColumns(const std::string &s) {
    int cols = 0;
    for (size_t i = 0; i < s.size();) {
        auto c = static_cast<unsigned char>(s[i]);
        size_t len = c < 0x80 ? 1 : c < 0xE0 ? 2 : c < 0xF0 ? 3 : 4;
        cols += len > 1 ? 2 : 1;
        i += len;
    }
    return cols;
}

std::string padToColumns(const std::string &s) {
    std::string out = s;
    for (int cols = displayColumns(out); cols < kMinCandidateColumns; cols += 2) {
        out += "　";
    }
    return out;
}

std::string trim(const std::string &s) {
    auto b = s.find_first_not_of(" \t\r");
    if (b == std::string::npos) return {};
    auto e = s.find_last_not_of(" \t\r");
    return s.substr(b, e - b + 1);
}

std::optional<bool> parseSwitch(std::string v) {
    std::transform(v.begin(), v.end(), v.begin(), [](unsigned char c) { return std::tolower(c); });
    if (v == "true" || v == "on" || v == "yes" || v == "1") return true;
    if (v == "false" || v == "off" || v == "no" || v == "0") return false;
    return std::nullopt;
}

const char *onOff(bool on) { return on ? "on" : "off"; }

std::filesystem::path daemonConfigPath() {
    const char *xdg = std::getenv("XDG_CONFIG_HOME");
    std::filesystem::path base;
    if (xdg && *xdg) {
        base = xdg;
    } else if (const char *home = std::getenv("HOME")) {
        base = std::filesystem::path(home) / ".config";
    }
    return base / "senti-ime" / "config";
}

bool saveAtomically(const std::filesystem::path &path, const std::string &text) {
    std::error_code ec;
    std::filesystem::create_directories(path.parent_path(), ec);
    auto tmp = path;
    tmp += ".tmp";
    {
        std::ofstream out(tmp, std::ios::trunc);
        if (!(out << text) || !out.flush()) return false;
    }
    std::filesystem::rename(tmp, path, ec);
    if (!ec) return true;
    std::filesystem::remove(tmp, ec);
    return false;
}

uint32_t namedKey(fcitx::KeySym s) {
    switch (s) {
    case FcitxKey_BackSpace: return IME_KEY_BACKSPACE;
    case FcitxKey_Return:
    case FcitxKey_KP_Enter: return IME_KEY_ENTER;
    case FcitxKey_Escape: return IME_KEY_ESCAPE;
    case FcitxKey_Tab: return IME_KEY_TAB;
    case FcitxKey_Left: return IME_KEY_LEFT;
    case FcitxKey_Right: return IME_KEY_RIGHT;
    case FcitxKey_Up: return IME_KEY_UP;
    case FcitxKey_Down: return IME_KEY_DOWN;
    case FcitxKey_Delete: return IME_KEY_DELETE;
    case FcitxKey_Home: return IME_KEY_HOME;
    case FcitxKey_End: return IME_KEY_END;
    case FcitxKey_Page_Up: return IME_KEY_PAGE_UP;
    case FcitxKey_Page_Down: return IME_KEY_PAGE_DOWN;
    default: return IME_KEY_NONE;
    }
}

uint32_t modsOf(const fcitx::Key &key) {
    uint32_t m = 0;
    if (key.states().test(fcitx::KeyState::Shift)) m |= IME_MOD_SHIFT;
    if (key.states().test(fcitx::KeyState::Ctrl)) m |= IME_MOD_CTRL;
    if (key.states().test(fcitx::KeyState::Alt)) m |= IME_MOD_ALT;
    if (key.states().test(fcitx::KeyState::Super)) m |= IME_MOD_SUPER;
    return m;
}

uint32_t capsOf(fcitx::InputContext *ic) {
    auto f = ic->capabilityFlags();
    uint32_t c = 0;
    if (f.test(fcitx::CapabilityFlag::Password)) c |= IME_CAP_PASSWORD;
    if (f.test(fcitx::CapabilityFlag::Sensitive)) c |= IME_CAP_SENSITIVE;
    if (f.test(fcitx::CapabilityFlag::Preedit)) c |= IME_CAP_PREEDIT;
    if (f.test(fcitx::CapabilityFlag::SurroundingText)) c |= IME_CAP_SURROUNDING_TEXT;
    if (f.test(fcitx::CapabilityFlag::Terminal)) c |= IME_CAP_TERMINAL;
    return c;
}

bool isPassword(fcitx::InputContext *ic) {
    return ic->capabilityFlags().test(fcitx::CapabilityFlag::Password);
}

bool isPrivate(fcitx::InputContext *ic) {
    auto f = ic->capabilityFlags();
    return f.test(fcitx::CapabilityFlag::Password) || f.test(fcitx::CapabilityFlag::Sensitive)
           || f.test(fcitx::CapabilityFlag::Terminal);
}

uint32_t charsToBytes(const std::string &s, unsigned chars) {
    size_t i = 0;
    while (i < s.size() && chars > 0) {
        ++i;
        while (i < s.size() && (static_cast<unsigned char>(s[i]) & 0xC0) == 0x80) ++i;
        --chars;
    }
    return static_cast<uint32_t>(i);
}

fcitx::TextFormatFlags formatOf(uint32_t style) {
    if (style & IME_STYLE_GHOST) {
        return fcitx::TextFormatFlags{fcitx::TextFormatFlag::Italic, fcitx::TextFormatFlag::DontCommit};
    }
    fcitx::TextFormatFlags f;
    if (style & IME_STYLE_UNDERLINE) f |= fcitx::TextFormatFlag::Underline;
    if (style & IME_STYLE_HIGHLIGHT) f |= fcitx::TextFormatFlag::HighLight;
    if (style & IME_STYLE_AUTO_CORRECTED) f |= fcitx::TextFormatFlag::Bold;
    return f;
}

class SentiCandidate : public fcitx::CandidateWord {
public:
    SentiCandidate(SentiImeEngine *engine, std::string text, int index)
        : fcitx::CandidateWord(fcitx::Text(std::move(text))), engine_(engine), index_(index) {}

    void select(fcitx::InputContext *ic) const override { engine_->selectCandidate(ic, index_); }

private:
    SentiImeEngine *engine_;
    int index_;
};

}

SentiImeEngine::SentiImeEngine(fcitx::Instance *instance)
    : instance_(instance), client_(ime_client_new(nullptr)) {
    reloadConfig();
    watchers_.emplace_back(instance_->watchEvent(
        fcitx::EventType::InputContextDestroyed, fcitx::EventWatcherPhase::Default,
        [this](fcitx::Event &e) {
            auto *ic = static_cast<fcitx::InputContextEvent &>(e).inputContext();
            if (auto id = knownId(ic)) {
                forget(ic);
                ime_destroy(client_, *id);
            }
        }));
    watchers_.emplace_back(instance_->watchEvent(
        fcitx::EventType::InputContextSurroundingTextUpdated, fcitx::EventWatcherPhase::Default,
        [this](fcitx::Event &e) {
            auto *ic = static_cast<fcitx::InputContextEvent &>(e).inputContext();
            if (auto id = knownId(ic)) sendSurrounding(ic, *id);
        }));
    watchFd();
}

SentiImeEngine::~SentiImeEngine() {
    watchers_.clear();
    ioEvent_.reset();
    ime_client_free(client_);
}

void SentiImeEngine::reloadConfig() {
    for (auto *opt : {&config_.similarSounds, &config_.wrongTones, &config_.typoFixing}) {
        opt->setValue(opt->defaultValue());
    }
    std::ifstream in(daemonConfigPath());
    for (std::string line; std::getline(in, line);) {
        line = line.substr(0, line.find('#'));
        auto eq = line.find('=');
        if (eq == std::string::npos) continue;
        auto value = parseSwitch(trim(line.substr(eq + 1)));
        if (!value) continue;
        auto key = trim(line.substr(0, eq));
        if (key == "similar_sounds") config_.similarSounds.setValue(*value);
        else if (key == "wrong_tones") config_.wrongTones.setValue(*value);
        else if (key == "typo_fixing") config_.typoFixing.setValue(*value);
    }
}

void SentiImeEngine::setConfig(const fcitx::RawConfig &raw) {
    config_.load(raw, true);
    std::string text = std::string("similar_sounds = ") + onOff(*config_.similarSounds) +
                       "\nwrong_tones = " + onOff(*config_.wrongTones) +
                       "\ntypo_fixing = " + onOff(*config_.typoFixing) + "\n";
    saveAtomically(daemonConfigPath(), text);
}

void SentiImeEngine::notify(const std::string &text) {
    auto *addon = instance_->addonManager().addon("notifications", true);
    if (!addon) return;
    addon->call<fcitx::INotifications::showTip>("senti-ime-notice", "Senti 注音", "senti-ime", "Senti 注音", text,
                                                12000);
}

uint64_t SentiImeEngine::idFor(fcitx::InputContext *ic) {
    auto [it, inserted] = ids_.try_emplace(ic->uuid(), nextId_);
    if (inserted) {
        uuids_.emplace(nextId_, ic->uuid());
        ++nextId_;
    }
    return it->second;
}

std::optional<uint64_t> SentiImeEngine::knownId(fcitx::InputContext *ic) const {
    auto it = ids_.find(ic->uuid());
    if (it == ids_.end()) return std::nullopt;
    return it->second;
}

void SentiImeEngine::forget(fcitx::InputContext *ic) {
    auto it = ids_.find(ic->uuid());
    if (it == ids_.end()) return;
    uuids_.erase(it->second);
    ids_.erase(it);
}

fcitx::InputContext *SentiImeEngine::find(uint64_t id) {
    auto it = uuids_.find(id);
    if (it == uuids_.end()) return nullptr;
    return instance_->inputContextManager().findByUUID(it->second);
}

void SentiImeEngine::sendSurrounding(fcitx::InputContext *ic, uint64_t id) {
    if (isPrivate(ic) || !ic->capabilityFlags().test(fcitx::CapabilityFlag::SurroundingText)) return;
    const auto &st = ic->surroundingText();
    if (!st.isValid()) return;
    ime_surrounding(client_, id, st.text().c_str(), charsToBytes(st.text(), st.cursor()));
    apply();
}

void SentiImeEngine::activate(const fcitx::InputMethodEntry &, fcitx::InputContextEvent &event) {
    auto *ic = event.inputContext();
    uint64_t id = idFor(ic);
    ime_focus_in(client_, id, ic->program().c_str(), capsOf(ic));
    sendSurrounding(ic, id);
    apply();
    watchFd();
}

void SentiImeEngine::deactivate(const fcitx::InputMethodEntry &, fcitx::InputContextEvent &event) {
    auto *ic = event.inputContext();
    if (auto id = knownId(ic)) {
        ime_focus_out(client_, *id);
        apply();
    }
    ic->inputPanel().reset();
    ic->updatePreedit();
    ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel);
}

void SentiImeEngine::reset(const fcitx::InputMethodEntry &, fcitx::InputContextEvent &event) {
    if (auto id = knownId(event.inputContext())) {
        ime_reset(client_, *id);
        apply();
    }
}

void SentiImeEngine::keyEvent(const fcitx::InputMethodEntry &, fcitx::KeyEvent &keyEvent) {
    if (keyEvent.isRelease()) return;
    auto *ic = keyEvent.inputContext();
    if (isPassword(ic)) return;

    const auto &key = keyEvent.key();
    uint32_t named = namedKey(key.sym());
    uint32_t uni = named ? 0 : fcitx::Key::keySymToUnicode(key.sym());
    if (!named && uni == 0) return;

    int handled = ime_key(client_, idFor(ic), uni, named, modsOf(key));
    apply();
    watchFd();
    if (handled) keyEvent.filterAndAccept();
}

void SentiImeEngine::selectCandidate(fcitx::InputContext *ic, int index) {
    if (index < 0 || index >= kPageSize) return;
    ime_key(client_, idFor(ic), static_cast<uint32_t>('1' + index), IME_KEY_NONE, 0);
    apply();
    watchFd();
}

void SentiImeEngine::apply() { ime_client_drain(client_, &SentiImeEngine::onAction, this); }

void SentiImeEngine::watchFd() {
    int fd = ime_client_fd(client_);
    if (fd == watchedFd_ && ioEvent_ && ioEvent_->isEnabled()) return;
    ioEvent_.reset();
    watchedFd_ = fd;
    if (fd < 0) return;
    ioEvent_ = instance_->eventLoop().addIOEvent(
        fd, fcitx::IOEventFlags{fcitx::IOEventFlag::In, fcitx::IOEventFlag::Err, fcitx::IOEventFlag::Hup},
        [this](fcitx::EventSourceIO *src, int, fcitx::IOEventFlags) {
            ime_client_read_ready(client_);
            apply();
            if (ime_client_current_fd(client_) != watchedFd_) src->setEnabled(false);
            return true;
        });
}

void SentiImeEngine::onAction(void *user, const ImeAction *a) {
    auto *self = static_cast<SentiImeEngine *>(user);
    auto *ic = self->find(a->ctx);
    if (!ic) return;

    switch (a->kind) {
    case IME_ACT_COMMIT:
        ic->inputPanel().setClientPreedit(fcitx::Text());
        ic->updatePreedit();
        ic->commitString(a->text);
        break;

    case IME_ACT_PREEDIT_BEGIN:
        self->preedit_ = fcitx::Text();
        self->preeditCursor_ = a->value;
        break;

    case IME_ACT_PREEDIT_SEG: self->preedit_.append(std::string(a->text), formatOf(a->value)); break;

    case IME_ACT_PREEDIT_END:
        self->preedit_.setCursor(static_cast<int>(self->preeditCursor_));
        if (ic->capabilityFlags().test(fcitx::CapabilityFlag::Preedit)) {
            ic->inputPanel().setClientPreedit(self->preedit_);
        } else {
            ic->inputPanel().setPreedit(self->preedit_);
        }
        ic->updatePreedit();
        ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel);
        break;

    case IME_ACT_CANDS_BEGIN:
        self->cands_.clear();
        self->candSel_ = a->value;
        break;

    case IME_ACT_CAND: self->cands_.emplace_back(a->text); break;

    case IME_ACT_CANDS_END:
        if (self->cands_.empty()) {
            ic->inputPanel().setAuxUp(fcitx::Text());
            ic->inputPanel().setAuxDown(fcitx::Text());
            ic->inputPanel().setCandidateList(nullptr);
        } else {
            const int total = static_cast<int>(self->cands_.size());
            const int sel = std::clamp(static_cast<int>(self->candSel_), 0, total - 1);
            const int pages = (total + kPageSize - 1) / kPageSize;
            const int base = sel / kPageSize * kPageSize;
            const int n = std::min(total - base, kPageSize);

            auto list = std::make_unique<fcitx::CommonCandidateList>();
            list->setPageSize(kPageSize);
            list->setLayoutHint(fcitx::CandidateLayoutHint::Vertical);
            list->setLabels({"1. ", "2. ", "3. ", "4. ", "5. ", "6. ", "7. ", "8. ", "9. "});
            for (int i = 0; i < n; ++i) {
                list->append<SentiCandidate>(self, padToColumns(self->cands_[base + i]), i);
            }
            list->setGlobalCursorIndex(sel - base);
            ic->inputPanel().setAuxUp(
                fcitx::Text("第 " + std::to_string(sel / kPageSize + 1) + "/" + std::to_string(pages) + " 頁"));
            ic->inputPanel().setCandidateList(std::move(list));
        }
        ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel);
        break;

    case IME_ACT_NOTICE: self->notify(a->text); break;
    }
}

class SentiImeFactory : public fcitx::AddonFactory {
    fcitx::AddonInstance *create(fcitx::AddonManager *manager) override {
        return new SentiImeEngine(manager->instance());
    }
};

FCITX_ADDON_FACTORY(SentiImeFactory);
