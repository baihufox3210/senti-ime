cmake_minimum_required(VERSION 3.21)
project(senti-ime-manager LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)
include(GNUInstallDirs)

find_package(Qt6 6.5 REQUIRED COMPONENTS Core Gui Network Qml Quick QuickControls2)
find_program(CARGO cargo REQUIRED)

get_filename_component(REPO_ROOT "${CMAKE_CURRENT_SOURCE_DIR}/../.." ABSOLUTE)
set(RUST_PROFILE "release" CACHE STRING "cargo profile: release or debug")
set_property(CACHE RUST_PROFILE PROPERTY STRINGS release debug)
if(RUST_PROFILE STREQUAL "release")
  set(CARGO_FLAGS --release)
endif()
if(DEFINED ENV{CARGO_TARGET_DIR})
  set(CARGO_TARGET "$ENV{CARGO_TARGET_DIR}")
else()
  set(CARGO_TARGET "${REPO_ROOT}/target")
endif()
set(FFI_LIB "${CARGO_TARGET}/${RUST_PROFILE}/libime_client_ffi.a")

add_custom_target(ime_client_ffi_manager ALL
  COMMAND "${CARGO}" build --locked -p ime-client-ffi ${CARGO_FLAGS}
  WORKING_DIRECTORY "${REPO_ROOT}"
  BYPRODUCTS "${FFI_LIB}"
  USES_TERMINAL
  COMMENT "Building ime-client-ffi")

qt_add_executable(senti-ime-manager src/main.cpp src/backend.cpp src/backend.h src/session.cpp src/session.h src/models.cpp src/models.h)
add_dependencies(senti-ime-manager ime_client_ffi_manager)
target_include_directories(senti-ime-manager PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/src" "${REPO_ROOT}/shells/fcitx5/src")
target_compile_options(senti-ime-manager PRIVATE -Wall -Wextra)

qt_policy(SET QTP0001 NEW)
set_source_files_properties(qml/Theme.qml PROPERTIES QT_QML_SINGLETON_TYPE TRUE)
qt_add_qml_module(senti-ime-manager
  URI SentiManager
  VERSION 1.0
  QML_FILES
    qml/Main.qml
    qml/Theme.qml
    qml/Btn.qml
    qml/Icon.qml
    qml/Logo.qml
    qml/Card.qml
    qml/Elevated.qml
    qml/Sheet.qml
    qml/PageHeader.qml
    qml/ThemeToggle.qml
    qml/FieldFrame.qml
    qml/Field.qml
    qml/ZhuyinField.qml
    qml/ImeInput.qml
    qml/ConfirmDialog.qml
    qml/WordsPage.qml
    qml/ModelsPage.qml
    qml/TestPage.qml)

target_link_libraries(senti-ime-manager PRIVATE
  Qt6::Core Qt6::Gui Qt6::Network Qt6::Qml Qt6::Quick Qt6::QuickControls2
  "${FFI_LIB}" pthread dl m)

install(TARGETS senti-ime-manager RUNTIME DESTINATION "${CMAKE_INSTALL_BINDIR}")
install(FILES senti-ime-manager.desktop DESTINATION "${CMAKE_INSTALL_DATADIR}/applications")
