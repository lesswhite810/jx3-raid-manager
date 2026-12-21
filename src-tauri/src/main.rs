#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod announcement;
mod app_config;
mod background_work;
mod char_sync;
mod char_sync_rollback_marks;
mod db;
mod desktop;
mod drop_table;
mod equip_sync;
mod game_directory;
mod gkp_parser;
mod jx3_process;
mod kungfu_data;
mod mingyi;
mod runtime_mode;
mod system_proxy;
#[cfg(feature = "test-build")]
mod test_seed;
mod trial_capture;
mod updater;

const PREPARE_INSTALL_DATA_FLAG: &str = "--prepare-install-data";

#[cfg(target_os = "windows")]
fn check_webview2() -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x08000000;

    // 检查注册表中的 WebView2 版本
    let output = Command::new("reg")
        .args([
            "query",
            r"HKLM\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
            "/v",
            "pv",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    match output {
        Ok(output) => {
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout);
                // 解析版本号
                let version = stdout.split_whitespace().last().unwrap_or("unknown");
                Ok(format!("WebView2 已安装，版本: {}", version))
            } else {
                // 尝试查询用户级安装
                let output2 = Command::new("reg")
                    .args([
                        "query",
                        r"HKCU\Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
                        "/v",
                        "pv",
                    ])
                    .creation_flags(CREATE_NO_WINDOW)
                    .output();

                if let Ok(output2) = output2 {
                    if output2.status.success() {
                        let stdout = String::from_utf8_lossy(&output2.stdout);
                        let version = stdout.split_whitespace().last().unwrap_or("unknown");
                        return Ok(format!("WebView2 已安装（用户级），版本: {}", version));
                    }
                }
                Err("WebView2 未安装".to_string())
            }
        }
        Err(e) => Err(format!("检查 WebView2 失败: {}", e)),
    }
}

/// 解析本应用的日志级别。
///
/// 默认只写 Info 及以上级别：扫描、结算补强等热路径每秒会产生大量 Debug 日志，
/// 逐条格式化并落盘本身就会拖慢扫描，正式使用也不需要这些细节。
/// 需要排查问题时可用环境变量 `JX3_LOG_LEVEL=debug`（或 trace）重新打开。
fn resolve_app_log_level() -> log::LevelFilter {
    match std::env::var("JX3_LOG_LEVEL") {
        Ok(raw) => match raw.trim().to_ascii_lowercase().as_str() {
            "trace" => log::LevelFilter::Trace,
            "debug" => log::LevelFilter::Debug,
            "info" => log::LevelFilter::Info,
            "warn" | "warning" => log::LevelFilter::Warn,
            "error" => log::LevelFilter::Error,
            "off" => log::LevelFilter::Off,
            other => {
                eprintln!("忽略无法识别的 JX3_LOG_LEVEL 取值: {other}");
                log::LevelFilter::Info
            }
        },
        // 调试构建保留完整日志，方便开发期定位问题。
        Err(_) => {
            if cfg!(debug_assertions) {
                log::LevelFilter::Debug
            } else {
                log::LevelFilter::Info
            }
        }
    }
}

fn init_logging() -> tauri_plugin_log::Builder {
    tauri_plugin_log::Builder::new()
        .level(resolve_app_log_level())
        .level_for("reqwest", log::LevelFilter::Info)
        .level_for("h2", log::LevelFilter::Info)
        .level_for("hyper", log::LevelFilter::Info)
        // MCP Bridge 的 WebSocket 底层 I/O TRACE 日志非常噪音，过滤到 Info 级别
        .level_for("tungstenite", log::LevelFilter::Info)
        .level_for("tokio_tungstenite", log::LevelFilter::Info)
        // 日志时间戳使用本地时区（默认 UTC，导致显示时间与北京时间差 8 小时）
        .timezone_strategy(tauri_plugin_log::TimezoneStrategy::UseLocal)
        .target(tauri_plugin_log::Target::new(
            tauri_plugin_log::TargetKind::Stdout,
        ))
        .target(tauri_plugin_log::Target::new(
            tauri_plugin_log::TargetKind::Webview,
        ))
        .target(tauri_plugin_log::Target::new(
            tauri_plugin_log::TargetKind::Folder {
                path: db::get_app_dir().unwrap_or(std::path::PathBuf::from(".")),
                file_name: Some("jx3-raid-manager.log".into()),
            },
        ))
        .rotation_strategy(tauri_plugin_log::RotationStrategy::KeepOne)
        .max_file_size(10 * 1024 * 1024)
}

fn is_prepare_install_data_mode() -> bool {
    std::env::args()
        .skip(1)
        .any(|arg| arg == PREPARE_INSTALL_DATA_FLAG)
}

fn run_prepare_install_data() -> Result<(), String> {
    // 使用跳过迁移的版本，避免安装时迁移副作用导致数据丢失。
    // 迁移逻辑留给应用正常启动时的 init_db 处理。
    db::init_db_skip_migration().map(|_| ())
}

/// 仅在单实例插件确认当前进程为主实例后执行，避免重复启动触发数据迁移或后台同步。
fn initialize_primary_instance(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    app.handle().plugin(init_logging().build())?;
    if let Err(error) = desktop::initialize_tray(app) {
        log::error!("系统托盘初始化失败，最小化将保留在任务栏: {}", error);
    }

    // 预先初始化数据库（确保表结构准备好）
    match db::init_db() {
        Ok(_) => log::info!("[INIT] 数据库预初始化完成"),
        Err(e) => log::error!("[INIT] 数据库预初始化失败: {}", e),
    }
    // 启动即收敛历史遗留的 scanning 记录：此前该翻转只在直播复核路径里跑，
    // 而那条路径要求游戏正在运行，导致游戏关闭后记录会长期停在「扫描中」。
    // 应用启动说明上一轮扫描已被中断，直接转成待确认交给用户处理。
    mingyi::drop_scanner::flip_interrupted_scanning_records();
    // 记录一次 JCL 缓存现场，便于分辨「缓存被清空」与「数据库文件被替换」
    mingyi::drop_scanner::log_jcl_cache_snapshot("应用启动时");
    let capture_config = app_config::get_app_config_internal().ok();
    let capture_enabled = capture_config
        .as_ref()
        .is_some_and(app_config::is_trial_screenshot_capture_enabled);
    trial_capture::start(app.handle().clone(), capture_enabled);
    mingyi::drop_scanner::live::start();
    // 每周从官网公告增量解析新团队副本（启动后延迟执行，不阻塞界面）
    announcement::start_weekly_scan();
    let capture_directory = capture_config
        .as_ref()
        .and_then(|config| config.game_directory.as_deref())
        .unwrap_or("");
    mingyi::drop_scanner::live::configure(
        capture_enabled,
        &game_directory::resolve_game_runtime_directory(capture_directory),
    );

    // 启动后台装备同步任务
    std::thread::spawn(|| {
        // 等待 2 秒让应用完全启动
        std::thread::sleep(std::time::Duration::from_secs(2));

        let rt = tokio::runtime::Runtime::new().expect("Failed to create Tokio runtime");
        rt.block_on(async {
            log::info!("[EquipSync] 开始后台装备同步...");
            match equip_sync::EquipSync::sync_if_needed().await {
                Ok(count) => {
                    if count > 0 {
                        log::info!("[EquipSync] 后台同步完成，共 {} 件装备", count);
                    } else {
                        log::info!("[EquipSync] 无需同步或已同步");
                    }
                }
                Err(e) => {
                    log::error!("[EquipSync] 后台同步失败: {}", e);
                }
            }
        });
    });

    // 检查 WebView2 并记录日志
    #[cfg(target_os = "windows")]
    {
        match check_webview2() {
            Ok(msg) => {
                log::info!("{}", msg);
                log::info!("WebView2 检查通过，应用将正常启动");
            }
            Err(msg) => {
                log::error!("{}", msg);
                log::error!("请安装 WebView2 运行时后重新启动应用");
                log::error!(
                    "下载链接: https://developer.microsoft.com/zh-cn/microsoft-edge/webview2/"
                );
            }
        }
    }

    Ok(())
}

fn main() {
    // 安装器的数据准备命令不创建桌面实例，保持其独立运行路径。
    if is_prepare_install_data_mode() {
        if let Err(error) = run_prepare_install_data() {
            eprintln!("准备安装版数据失败: {}", error);
            std::process::exit(1);
        }
        return;
    }

    std::panic::set_hook(Box::new(|info| {
        log::error!("Panic occurred: {:?}", info);
    }));

    let builder = tauri::Builder::default()
        // 必须第一个注册：重复实例在初始化其他插件、窗口和应用数据之前退出。
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            log::info!("[恢复窗口] 触发来源: 重复启动 exe (single-instance 回调)");
            desktop::restore_main_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_http::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_fs::init());

    let builder = if option_env!("TAURI_PUBLIC_KEY")
        .unwrap_or("")
        .trim()
        .is_empty()
    {
        builder
    } else {
        builder.plugin(tauri_plugin_updater::Builder::new().build())
    };

    // MCP Bridge 插件仅在 debug 模式下启用
    #[cfg(debug_assertions)]
    let builder = builder.plugin(tauri_plugin_mcp_bridge::init());

    builder
        .setup(initialize_primary_instance)
        .invoke_handler(tauri::generate_handler![
            desktop::minimize_main_window,
            desktop::hide_main_window,
            desktop::quit_app,
            system_proxy::get_system_proxy,
            gkp_parser::parse_binary_gkp,
            game_directory::scan_game_directory,
            game_directory::auto_parse_game_directory,
            game_directory::import_local_accounts,
            game_directory::analyze_roles,
            game_directory::preview_importable_roles,
            game_directory::import_selected_roles,
            game_directory::validate_game_directory,
            game_directory::scan_jx3_clients,
            game_directory::generate_deterministic_uuid,
            mingyi::equipment_library::get_role_equipment,
            mingyi::role_snapshot::get_role_snapshots,
            db::db_init,
            // 新的版本管理命令
            db::db_get_version_info,
            db::db_is_local_storage_migrated,
            db::db_set_local_storage_migrated,
            // 账号相关
            db::db_save_accounts,
            db::db_get_accounts_structured,
            db::db_get_accounts_with_roles,
            db::db_get_roles_by_account,
            db::db_get_all_roles,
            db::db_save_account_structured,
            db::db_save_role_structured,
            db::db_delete_account_structured,
            db::db_delete_role_structured,
            db::db_delete_raid_structured,
            // 记录相关
            db::db_get_records,
            db::db_get_pending_records,
            db::db_save_records,
            db::db_add_record,
            db::db_delete_record,
            db::db_get_records_by_raid,
            // 副本相关
            db::db_get_raids,
            db::db_save_raids,
            db::db_get_raid_versions,
            // 官网公告 → 新团队副本
            announcement::announcement_scan_now,
            announcement::announcement_get_status,
            announcement::announcement_get_ingested,
            announcement::announcement_delete_ingested,
            announcement::announcement_update_ingested,
            announcement::announcement_add_difficulty,
            // 赛季相关
            db::db_get_game_versions,
            db::db_save_game_version,
            db::db_get_seasons,
            db::db_get_seasons_by_version,
            db::db_save_season,
            db::db_get_season_for_date,
            db::db_get_current_season,
            // 配置相关
            db::db_get_config,
            db::db_save_config,
            db::db_get_config_debug,
            db::db_reset_config,
            // 应用配置（V14+，引导与活跃检测专用 key-value 存储）
            app_config::get_app_config,
            app_config::set_game_directory,
            app_config::complete_setup,
            app_config::reset_setup,
            app_config::set_auto_scan_enabled,
            app_config::set_trial_screenshot_recognition_enabled,
            app_config::set_auto_refresh_equip_score_enabled,
            app_config::set_close_behavior,
            app_config::set_raid_view_mode,
            app_config::set_show_weekly_raids_enabled,
            app_config::set_hide_non_max_level_roles_enabled,
            app_config::get_theme,
            app_config::set_theme,
            app_config::clear_db_recovery_notice,
            // JX3 进程检测（C 阶段）
            jx3_process::get_jx3_runtime_status,
            // 活跃检测（C 阶段）
            mingyi::active_detector::detect_accounts_active,
            // 副本掉落自动扫描（B 阶段）
            mingyi::drop_scanner::scan_raid_drops,
            mingyi::drop_scanner::scan_all_active_raid_drops,
            mingyi::drop_scanner::scan_raids_in_range,
            mingyi::drop_scanner::confirm_record,
            mingyi::drop_scanner::reject_record,
            mingyi::drop_scanner::clear_jcl_cache,
            // 茗伊秘境统计补齐副本 CD
            mingyi::progress::get_mingyi_map_catalog,
            mingyi::progress::scan_mingyi_progress,
            mingyi::progress::get_mingyi_progress_candidates,
            mingyi::progress::get_mingyi_progress_coverage,
            mingyi::progress::confirm_mingyi_progress_candidate,
            mingyi::progress::reject_mingyi_progress_candidate,
            // 缓存相关
            db::db_get_cache,
            db::db_save_cache,
            // 装备相关
            db::db_save_equipments,
            db::db_get_equipments,
            db::db_clear_equipments,
            equip_sync::equip_force_sync,
            // 跨角色设置同步
            char_sync::list_syncable_roles,
            char_sync::sync_character_settings,
            char_sync::list_char_sync_backups,
            char_sync::rollback_char_sync,
            char_sync_rollback_marks::list_char_sync_rollback_marks,
            char_sync_rollback_marks::set_char_sync_rollback_mark,
            char_sync_rollback_marks::clear_char_sync_rollback_marks,
            // 试炼记录
            db::db_add_trial_record,
            db::db_get_trial_records,
            db::db_update_trial_draw_flipped_index,
            db::db_update_trial_draw_equipment,
            db::db_delete_trial_record,
            // 百战记录
            db::db_add_baizhan_record,
            db::db_get_baizhan_records,
            db::db_delete_baizhan_record,
            db::db_update_baizhan_record,
            db::db_delete_directory,
            // 副本收藏
            db::db_get_favorite_raids,
            db::db_add_favorite_raid,
            db::db_remove_favorite_raid,
            db::db_is_favorite_raid,
            // 角色可见性配置 (V5+)
            db::db_get_instance_types,
            db::db_get_all_role_visibility,
            db::db_save_role_visibility,
            // 团队副本角色可见性配置 (V6+)
            db::db_get_all_raid_role_visibility,
            db::db_get_raid_role_visibility,
            db::db_save_raid_role_visibility,
            // 数据目录管理
            db::db_get_data_dir_info,
            db::db_get_default_data_dir,
            db::db_check_target_dir_has_db,
            db::db_set_custom_data_dir,
            db::db_reset_custom_data_dir,
            updater::updater_get_runtime_info,
            updater::updater_check,
            updater::updater_download_and_install,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
