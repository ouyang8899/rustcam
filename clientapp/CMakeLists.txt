cmake_minimum_required(VERSION 3.16)

project(rustcam-client VERSION 1.0.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

if(MSVC)
    add_compile_options(/utf-8)
endif()

set(CMAKE_AUTOMOC ON)
set(CMAKE_AUTORCC ON)
set(CMAKE_AUTOUIC ON)
set(CMAKE_INCLUDE_CURRENT_DIR ON)

if(POLICY CMP0143)
    cmake_policy(SET CMP0143 NEW)
endif()

find_package(Qt5 COMPONENTS Core Widgets Network Concurrent Svg WebSockets Multimedia QUIET)
if(Qt5_FOUND)
    set(QT_VERSION_MAJOR 5)
    set(QT_VERSION_STRING ${Qt5_VERSION})
    message(STATUS "Detected Qt5: ${Qt5_VERSION}")
else()
    find_package(Qt6 COMPONENTS Core Widgets Network Concurrent Svg WebSockets Multimedia QUIET)
    if(Qt6_FOUND)
        set(QT_VERSION_MAJOR 6)
        set(QT_VERSION_STRING ${Qt6_VERSION})
        message(STATUS "Detected Qt6: ${Qt6_VERSION}")
        set(CMAKE_CXX_STANDARD 20)
    else()
        message(FATAL_ERROR "Neither Qt5 nor Qt6 found. Please install Qt 5.15 or Qt 6.2+")
    endif()
endif()

set(RUSTCAM_QT_VERSION_MAJOR ${QT_VERSION_MAJOR})
set(RUSTCAM_QT_VERSION_STRING ${QT_VERSION_STRING})

if(QT_VERSION_MAJOR EQUAL 6)
    set(QT_COMPONENTS Core Widgets Network Concurrent WebSockets Multimedia)
    set(QT_DISABLE_DEPRECATED_BEFORE 0x060300)
else()
    set(QT_COMPONENTS Core Widgets Network Concurrent WebSockets Multimedia)
    set(QT_DISABLE_DEPRECATED_BEFORE 0x051500)
endif()

option(ENABLE_COVERAGE "Enable code coverage" OFF)

# --- pro (commercial) features ----------------------------------------------
# Pro 版功能（无人机/移动眼等）全部位于 clientapp/pro/，默认不参与构建。
# 打开方式：cmake -DBUILD_PRO=ON 或使用 vs2019-qt5152-pro preset。
option(BUILD_PRO "Build pro (commercial) features" OFF)

if(ENABLE_COVERAGE)
    set(CMAKE_CXX_FLAGS "${CMAKE_CXX_FLAGS} --coverage")
    set(CMAKE_EXE_LINKER_FLAGS "--coverage")
endif()

include(GNUInstallDirs)
include(CMakePackageConfigHelpers)

set(CMAKE_RUNTIME_OUTPUT_DIRECTORY ${CMAKE_BINARY_DIR}/bin)
set(CMAKE_LIBRARY_OUTPUT_DIRECTORY ${CMAKE_BINARY_DIR}/lib)
set(CMAKE_ARCHIVE_OUTPUT_DIRECTORY ${CMAKE_BINARY_DIR}/lib)

set(THIRD_PARTY_DIR ${CMAKE_SOURCE_DIR}/3rd_party)

set(FFMPEG_DIR ${THIRD_PARTY_DIR}/ffmpeg-n8.1.3-win64-lgpl-shared-8.1)
set(BRIDGE_PLAYER_DIR ${THIRD_PARTY_DIR}/bridge_player)

set(FFMPEG_INCLUDE_DIR ${FFMPEG_DIR}/include)
set(FFMPEG_LIB_DIR ${FFMPEG_DIR}/lib)
set(BRIDGE_PLAYER_INCLUDE_DIR ${BRIDGE_PLAYER_DIR}/include)
set(BRIDGE_PLAYER_LIB_DIR ${BRIDGE_PLAYER_DIR}/lib)
set(BRIDGE_PLAYER_BIN_DIR ${BRIDGE_PLAYER_DIR}/bin)

# sqlite3: header and static library built from 3rd_party/source into the shared prefix.
set(SQLITE3_INCLUDE_DIR ${THIRD_PARTY_DIR}/include)
if(WIN32)
    set(SQLITE3_LIBRARY ${THIRD_PARTY_DIR}/lib/sqlite3.lib)
elseif(EXISTS ${THIRD_PARTY_DIR}/lib/libsqlite3.a)
    set(SQLITE3_LIBRARY ${THIRD_PARTY_DIR}/lib/libsqlite3.a)
else()
    # No prebuilt static library for this platform: use the system one.
    set(SQLITE3_LIBRARY sqlite3)
endif()

add_library(bridge_player SHARED IMPORTED)
set_target_properties(bridge_player PROPERTIES
    IMPORTED_LOCATION ${BRIDGE_PLAYER_BIN_DIR}/bridge_player.dll
    IMPORTED_IMPLIB ${BRIDGE_PLAYER_LIB_DIR}/bridge_player.lib
)

# --- CEF (Chromium Embedded Framework) ---------------------------------------
include(${CMAKE_SOURCE_DIR}/cmake/CEF.cmake)

enable_testing()
# 测试目录可能�?.gitignore 排除（本地存在但不在版本库里），
# 只在目录确实存在时才加入构建，保证干净的检出也�?configure�?
foreach(_test_dir cef_smoke bridge_protocol_test map_page_test timeline_test plugin_order_test player_engine_config_test tour_layout_picker_test server_api_post_test ws_client_test audio_talk_client_test live_video_channel_test browser_protocol_test browser_window_host_test cef_embed_spike browser_stub browser_process_isolation_test browser_host_wait_test)
    if(EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/tests/${_test_dir}/CMakeLists.txt")
        add_subdirectory(tests/${_test_dir})
    else()
        message(STATUS "Skip test dir not present: tests/${_test_dir}")
    endif()
endforeach()

add_subdirectory(common)
add_subdirectory(core)
add_subdirectory(interfaces)
add_subdirectory(resources)
add_subdirectory(rustcam_plugins)

# CEF 宿主进程：独立可执行文件，自带 CEF 运行时文件。
# clientapp 进程不再加载 libcef.dll。
add_subdirectory(browser)

# CefBrowserWidget 回归测试依赖 core/common/browser/map，放在这些目标定义之后。
if(EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/tests/map_browser_widget_test/CMakeLists.txt")
    add_subdirectory(tests/map_browser_widget_test)
endif()

if(EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/tests/map_loading_overlay_test/CMakeLists.txt")
    add_subdirectory(tests/map_loading_overlay_test)
endif()

if(BUILD_PRO)
    add_subdirectory(pro)
endif()

set(CONFIG_TEMPLATE "resources/config/default.json.in")
configure_file(${CONFIG_TEMPLATE} ${CMAKE_BINARY_DIR}/bin/config/default.json @ESCAPE)

file(COPY ${CMAKE_SOURCE_DIR}/resources/qss DESTINATION ${CMAKE_BINARY_DIR}/bin/resources/)
file(COPY ${CMAKE_SOURCE_DIR}/resources/icons DESTINATION ${CMAKE_BINARY_DIR}/bin/resources/)
file(COPY ${CMAKE_SOURCE_DIR}/resources/fonts DESTINATION ${CMAKE_BINARY_DIR}/bin/resources/)
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/bin/translations)
file(COPY ${CMAKE_SOURCE_DIR}/translations DESTINATION ${CMAKE_BINARY_DIR}/bin/)
file(COPY ${CMAKE_SOURCE_DIR}/rustcam_plugins/map/web
     DESTINATION ${CMAKE_BINARY_DIR}/bin/rustcam_plugins/map/)

find_program(LRELEASE_EXECUTABLE lrelease)
if(LRELEASE_EXECUTABLE)
    file(GLOB TS_FILES "${CMAKE_SOURCE_DIR}/translations/*.ts")
    foreach(TS_FILE ${TS_FILES})
        get_filename_component(QM_FILE ${TS_FILE} NAME_WE)
        set(QM_FILE "${CMAKE_BINARY_DIR}/bin/translations/${QM_FILE}.qm")
        add_custom_command(
            OUTPUT ${QM_FILE}
            COMMAND ${LRELEASE_EXECUTABLE} ${TS_FILE} -qm ${QM_FILE}
            DEPENDS ${TS_FILE}
            COMMENT "Compiling ${TS_FILE} to ${QM_FILE}"
        )
        list(APPEND QM_FILES ${QM_FILE})
    endforeach()
    if(QM_FILES)
        add_custom_target(translations ALL DEPENDS ${QM_FILES})
    endif()
else()
    message(STATUS "lrelease not found, translations will not be compiled")
endif()

file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/bin/rustcam_plugins)

# --- runtime deployment ------------------------------------------------------
# Everything the executable needs at run time: third party libraries and
# the Qt runtime. Without these the build output cannot be started.
#
# CEF 的运行时文件清单在 cmake/CEF.cmake 里定义（浏览器进程单独部署）。
set(THIRD_PARTY_RUNTIME_FILES
    ${THIRD_PARTY_DIR}/bin/libcurl.dll
    ${THIRD_PARTY_DIR}/bin/libcrypto-3-x64.dll
    ${THIRD_PARTY_DIR}/bin/libssl-3-x64.dll
    ${THIRD_PARTY_DIR}/bin/zlib.dll
)

# Qt shared libraries. Both the release and the debug flavours are deployed
# so that the build output runs in every configuration. The location is
# derived from the imported Qt target because the imported location of a
# multi-config generator is not per configuration.
set(QT_RUNTIME_FILES "")
set(QT_RUNTIME_MODULES Core Gui Widgets Network Svg Concurrent WebSockets Multimedia)
if(TARGET Qt5::Core)
    get_target_property(_qt_core_location Qt5::Core LOCATION)
    if(_qt_core_location)
        get_filename_component(_qt_bin_dir "${_qt_core_location}" DIRECTORY)
        foreach(_qt_module ${QT_RUNTIME_MODULES})
            list(APPEND QT_RUNTIME_FILES "${_qt_bin_dir}/Qt5${_qt_module}.dll")
            list(APPEND QT_RUNTIME_FILES "${_qt_bin_dir}/Qt5${_qt_module}d.dll")
        endforeach()
    endif()
endif()

# The "platforms" plugin is required for QApplication to start. It lives next
# to the Qt libraries in <qt>/plugins/platforms.
set(QT_PLATFORM_FILES "")
if(TARGET Qt5::Core)
    get_target_property(_qt_core_location Qt5::Core LOCATION)
    if(_qt_core_location)
        get_filename_component(_qt_bin_dir "${_qt_core_location}" DIRECTORY)
        get_filename_component(_qt_root "${_qt_bin_dir}" DIRECTORY)
        set(QT_PLATFORM_FILES
            "${_qt_root}/plugins/platforms/qwindows.dll"
            "${_qt_root}/plugins/platforms/qwindowsd.dll")
    endif()
endif()

set(QT_SVG_IMAGE_FILES "")
set(QT_SVG_ICON_FILES "")
if(TARGET Qt5::Core)
    get_target_property(_qt_core_location Qt5::Core LOCATION)
    if(_qt_core_location)
        get_filename_component(_qt_bin_dir "${_qt_core_location}" DIRECTORY)
        get_filename_component(_qt_root "${_qt_bin_dir}" DIRECTORY)
        foreach(_svg_image
                "${_qt_root}/plugins/imageformats/qsvg.dll"
                "${_qt_root}/plugins/imageformats/qsvgd.dll")
            if(EXISTS "${_svg_image}")
                list(APPEND QT_SVG_IMAGE_FILES "${_svg_image}")
            endif()
        endforeach()
        foreach(_svg_icon
                "${_qt_root}/plugins/iconengines/qsvgicon.dll"
                "${_qt_root}/plugins/iconengines/qsvgicond.dll")
            if(EXISTS "${_svg_icon}")
                list(APPEND QT_SVG_ICON_FILES "${_svg_icon}")
            endif()
        endforeach()
    endif()
endif()

add_custom_target(runtime_files ALL
    COMMAND ${CMAKE_COMMAND} -E copy_if_different
        ${THIRD_PARTY_RUNTIME_FILES}
        $<TARGET_FILE_DIR:rustcam-client>
    COMMAND ${CMAKE_COMMAND} -E copy_if_different
        ${QT_RUNTIME_FILES}
        $<TARGET_FILE_DIR:rustcam-client>
    COMMENT "Deploying runtime files (third party, Qt) for rustcam-client"
)

if(QT_PLATFORM_FILES)
    add_custom_command(TARGET runtime_files POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E make_directory
            $<TARGET_FILE_DIR:rustcam-client>/platforms
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            ${QT_PLATFORM_FILES}
            $<TARGET_FILE_DIR:rustcam-client>/platforms/
    )
endif()

if(QT_SVG_IMAGE_FILES)
    add_custom_command(TARGET runtime_files POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E make_directory
            $<TARGET_FILE_DIR:rustcam-client>/imageformats
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            ${QT_SVG_IMAGE_FILES}
            $<TARGET_FILE_DIR:rustcam-client>/imageformats/
    )
endif()

if(QT_SVG_ICON_FILES)
    add_custom_command(TARGET runtime_files POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E make_directory
            $<TARGET_FILE_DIR:rustcam-client>/iconengines
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
            ${QT_SVG_ICON_FILES}
            $<TARGET_FILE_DIR:rustcam-client>/iconengines/
    )
endif()

# QAudioInput 需要 Qt 的 audio 后端插件（Windows 下为 qtaudio_windows.dll）。
if(TARGET Qt5::Multimedia AND _qt_root)
    if(IS_DIRECTORY "${_qt_root}/plugins/audio")
        add_custom_command(TARGET runtime_files POST_BUILD
            COMMAND ${CMAKE_COMMAND} -E make_directory
                $<TARGET_FILE_DIR:rustcam-client>/audio
            COMMAND ${CMAKE_COMMAND} -E copy_directory
                ${_qt_root}/plugins/audio
                $<TARGET_FILE_DIR:rustcam-client>/audio
        )
    endif()
endif()

message(STATUS "=================================================")
message(STATUS "rustcam-client v${PROJECT_VERSION}")
message(STATUS "Qt Version: ${QT_VERSION_STRING} (Major: ${QT_VERSION_MAJOR})")
message(STATUS "Build Type: ${CMAKE_BUILD_TYPE}")
message(STATUS "Install Prefix: ${CMAKE_INSTALL_PREFIX}")
message(STATUS "FFmpeg: ${FFMPEG_DIR}")
message(STATUS "BridgePlayer: ${BRIDGE_PLAYER_DIR}")
message(STATUS "=================================================")
