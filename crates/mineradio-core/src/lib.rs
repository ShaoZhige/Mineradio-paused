//! Mineradio 的纯逻辑层：不碰窗口、不碰网络传输、不依赖 tauri。
//!
//! 放这里的判断标准是「给同样的输入必然给同样的输出」——这样它才能被单元测试、
//! 被 axum 直接调用、也能被 rust-anything 的录制回放验证。

pub mod api_routes;
pub mod app_info;
pub mod apple_music_api;
pub mod apple_music_lyrics;
pub mod audio_proxy;
pub mod beatmap_cache;
pub mod credential_store;
pub mod cuefield_feedback;
pub mod dj_analyzer;
pub mod dj_pipeline;
pub mod dj_worker;
pub mod js;
pub mod kugou_credentials;
pub mod kugou_mapping;
pub mod kugou_membership;
pub mod listen_report;
pub mod netease_album;
pub mod netease_artist;
pub mod netease_crypto;
pub mod netease_login;
pub mod netease_login_qr;
pub mod netease_lyric;
pub mod netease_mapping;
pub mod netease_playback;
pub mod netease_playlist_tracks;
pub mod netease_request;
pub mod netease_search;
pub mod netease_song_url;
pub mod podcast_hot;
pub mod podcast_mapping;
pub mod qishui_auth;
pub mod qishui_client_bridge;
pub mod qishui_client_state;
pub mod qishui_decrypt;
pub mod qishui_media;
pub mod qishui_profile;
pub mod qishui_qr_login;
pub mod qishui_stream;
pub mod qq_common;
pub mod qq_vip;
pub mod server_common;
pub mod spotify_auth;
pub mod spotify_cdp;
pub mod spotify_cdp_bridge;
pub mod spotify_cdp_session;
pub mod spotify_mapping;
pub mod spotify_partner;
pub mod static_assets;
pub mod update_check;
pub mod update_fetch;
pub mod weather_radio;
