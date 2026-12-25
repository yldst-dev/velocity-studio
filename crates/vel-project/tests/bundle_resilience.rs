use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::Arc;

use tempfile::TempDir;
use vel_project::{
    FramePtsRecord, ProjectBundle, ProjectError, compute_partial_xxh3, export_project_fcpxml,
    put_render_cache_file, verify_export_disk_space,
};
use vel_schema::{
    AssetStorageMode, BeatKind, BeatMarker, BeatSource, Clip, MediaKind, MotionBlurConfig,
    ProjectOp, ProjectTransaction, Rational, VelocityConfig, VelocityKeyframe, new_entity_id,
};

#[test]
fn wal_crash_recovery_replays_unflushed_transactions_and_ignores_torn_tail() {
    let dir = TempDir::new().expect("temp dir");
    let bundle_dir = dir.path().join("FragMontage.vproj");

    let mut bundle =
        ProjectBundle::create(&bundle_dir, "FragMontage", 1920, 1080, Rational::FPS_60)
            .expect("create bundle");
    let video_track_id = bundle.project.tracks[1].id.clone();
    let clip_id = new_entity_id();

    let tx1 = ProjectTransaction {
        seq: 1,
        label: "Insert ace clip".to_string(),
        operations: vec![ProjectOp::UpsertClip {
            track_id: video_track_id,
            clip: Clip {
                id: clip_id.clone(),
                asset_id: None,
                name: "Valorant Ace".to_string(),
                timeline_start_us: 0,
                duration_us: 3_000_000,
                source_in_us: 0,
                velocity: VelocityConfig::default(),
                motion_blur: MotionBlurConfig::default(),
                effects: Vec::new(),
                volume_db: 0.0,
                muted: false,
                audio_muted: false,
                opacity: 1.0,
                blend_mode: vel_schema::LayerBlendMode::Normal,
                markers: Vec::new(),
                anchors: Vec::new(),
                beat_pins: Vec::new(),
                connected_to_beat_id: None,
                adjust: Default::default(),
            },
        }],
    };
    let tx2 = ProjectTransaction {
        seq: 2,
        label: "Add drop beat".to_string(),
        operations: vec![ProjectOp::UpsertBeatMarker {
            marker: BeatMarker {
                id: new_entity_id(),
                time_us: 1_250_000,
                kind: BeatKind::Drop,
                energy: 1.0,
                source: BeatSource::Manual,
            },
        }],
    };

    bundle.record_wal_only(tx1).expect("append tx1");
    bundle.record_wal_only(tx2).expect("append tx2");

    let mut wal_file = OpenOptions::new()
        .append(true)
        .open(bundle.paths.journal_wal())
        .expect("open wal");
    wal_file
        .write_all(b"{\"seq\":3,\"crc32\":123,\"payload\":\"{truncated")
        .expect("write torn line");
    wal_file.sync_all().expect("sync torn line");
    drop(wal_file);
    drop(bundle);

    let (reopened, replay, diagnostics) = ProjectBundle::open(&bundle_dir).expect("reopen bundle");
    assert_eq!(replay.applied_transactions, 2);
    assert_eq!(replay.truncated_tail_lines, 1);
    assert!(diagnostics.is_empty());
    assert_eq!(reopened.project.last_seq, 2);
    assert!(reopened.project.find_clip(&clip_id).is_some());
    assert_eq!(reopened.project.audio_sync.markers.len(), 1);
    assert_eq!(reopened.project.audio_sync.markers[0].time_us, 1_250_000);
}

fn marker_transaction(seq: u64) -> ProjectTransaction {
    ProjectTransaction {
        seq,
        label: format!("marker {seq}"),
        operations: vec![ProjectOp::UpsertBeatMarker {
            marker: BeatMarker {
                id: format!("m{seq}"),
                time_us: seq * 1_000_000,
                kind: BeatKind::Kick,
                energy: 1.0,
                source: BeatSource::Manual,
            },
        }],
    }
}

#[test]
fn damaged_journal_entry_keeps_project_openable_and_preserves_the_original() {
    let dir = TempDir::new().expect("temp dir");
    let bundle_dir = dir.path().join("Damaged.vproj");
    let mut bundle = ProjectBundle::create(&bundle_dir, "Damaged", 1920, 1080, Rational::FPS_60)
        .expect("create bundle");
    for seq in 1..=3 {
        bundle
            .record_wal_only(marker_transaction(seq))
            .expect("append");
    }
    let wal_path = bundle.paths.journal_wal();
    drop(bundle);
    let damaged = fs::read_to_string(&wal_path)
        .expect("read wal")
        .replace("marker 2", "marker X");
    fs::write(&wal_path, &damaged).expect("damage wal");

    let (reopened, replay, diagnostics) = ProjectBundle::open(&bundle_dir).expect("still opens");
    assert_eq!(replay.applied_transactions, 1);
    assert_eq!(replay.corrupt_entries_dropped, 2);
    assert!(diagnostics.iter().any(|d| d.code == "JOURNAL_CORRUPTED"));
    assert_eq!(reopened.project.audio_sync.markers.len(), 1);
    let preserved = fs::read_to_string(bundle_dir.join("journal.wal.corrupt")).expect("kept copy");
    assert_eq!(preserved, damaged);
}

#[test]
fn background_checkpoint_never_loses_or_reverts_newer_edits() {
    let dir = TempDir::new().expect("temp dir");
    let bundle_dir = dir.path().join("Background.vproj");
    let mut bundle = ProjectBundle::create(&bundle_dir, "Background", 1920, 1080, Rational::FPS_60)
        .expect("create bundle");
    bundle
        .record_wal_only(marker_transaction(1))
        .expect("append 1");
    let first = bundle.begin_checkpoint();
    bundle
        .record_wal_only(marker_transaction(2))
        .expect("append 2");
    first.write().expect("write first");
    bundle.finish_checkpoint(&first).expect("finish first");
    drop(bundle);
    let (mut bundle, replay, _) = ProjectBundle::open(&bundle_dir).expect("reopen");
    assert_eq!(replay.applied_transactions, 1);
    assert_eq!(bundle.project.audio_sync.markers.len(), 2);

    let stale = bundle.begin_checkpoint();
    bundle
        .commit_transaction(marker_transaction(3))
        .expect("commit 3");
    stale.write().expect("stale write is skipped");
    bundle.finish_checkpoint(&stale).expect("finish stale");
    drop(bundle);
    let (bundle, _, _) = ProjectBundle::open(&bundle_dir).expect("reopen again");
    assert_eq!(bundle.project.audio_sync.markers.len(), 3);
}

#[test]
fn offline_media_relinks_automatically_after_move_and_rename_via_xxh3() {
    let dir = TempDir::new().expect("temp dir");
    let bundle_dir = dir.path().join("RelinkTest.vproj");
    let source_dir = dir.path().join("captures");
    let moved_dir = dir.path().join("archive").join("nested");
    fs::create_dir_all(&source_dir).expect("create source dir");
    fs::create_dir_all(&moved_dir).expect("create moved dir");

    let original_clip = source_dir.join("raw_clutch.mp4");
    let payload: Vec<u8> = (0..(256 * 1024)).map(|i| ((i * 31) % 251) as u8).collect();
    fs::write(&original_clip, &payload).expect("write clip");

    let mut bundle =
        ProjectBundle::create(&bundle_dir, "RelinkTest", 1920, 1080, Rational::FPS_120)
            .expect("create bundle");

    let copied = bundle
        .ingest_file(
            &original_clip,
            vel_project::MediaIngestMeta {
                kind: MediaKind::Video,
                storage_mode: AssetStorageMode::CopyToBundle,
                duration_us: 5_000_000,
                width: Some(1920),
                height: Some(1080),
                fps: Some(Rational::FPS_120),
                is_vfr: false,
            },
        )
        .expect("copy ingest");
    assert!(copied.used_hard_link);

    let linked = bundle
        .ingest_file(
            &original_clip,
            vel_project::MediaIngestMeta {
                kind: MediaKind::Video,
                storage_mode: AssetStorageMode::LeaveInPlace,
                duration_us: 5_000_000,
                width: Some(1920),
                height: Some(1080),
                fps: Some(Rational::FPS_120),
                is_vfr: true,
            },
        )
        .expect("leave-in-place ingest");
    let leave_id = linked.asset.id.clone();
    bundle.checkpoint().expect("checkpoint");

    let moved_clip = moved_dir.join("renamed_final_clutch_v2.mp4");
    fs::rename(&original_clip, &moved_clip).expect("move and rename clip");

    let diagnostics = bundle.scan_offline().expect("scan offline");
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].code, "MEDIA_OFFLINE");
    assert!(bundle.project.assets[&leave_id].is_offline);

    let relinked = bundle
        .relink_from_dir(&dir.path().join("archive"))
        .expect("relink");
    assert_eq!(relinked, vec![leave_id.clone()]);
    assert!(!bundle.project.assets[&leave_id].is_offline);
    assert_eq!(
        bundle.project.assets[&leave_id].original_path,
        moved_clip.to_string_lossy()
    );

    let (hash_a, size_a) = compute_partial_xxh3(&moved_clip).expect("hash moved");
    assert_eq!(hash_a, linked.asset.content_hash_xxh3);
    assert_eq!(size_a, payload.len() as u64);
}

#[test]
fn lru_cache_eviction_pts_index_backups_and_disk_check_work() {
    let dir = TempDir::new().expect("temp dir");
    let bundle_dir = dir.path().join("CacheTest.vproj");
    let mut bundle = ProjectBundle::create(&bundle_dir, "CacheTest", 2560, 1440, Rational::FPS_60)
        .expect("create bundle");
    bundle.cache_limit_bytes = 2_000;

    let f1 = put_render_cache_file(
        &bundle.paths,
        &bundle.db,
        "flow_oldest",
        "rife_flows",
        "oldest.bin",
        &vec![1u8; 1_000],
        Some(100),
    )
    .expect("put oldest");
    let f2 = put_render_cache_file(
        &bundle.paths,
        &bundle.db,
        "flow_middle",
        "rife_flows",
        "middle.bin",
        &vec![2u8; 1_000],
        Some(200),
    )
    .expect("put middle");
    let f3 = put_render_cache_file(
        &bundle.paths,
        &bundle.db,
        "flow_newest",
        "rife_flows",
        "newest.bin",
        &vec![3u8; 1_000],
        Some(300),
    )
    .expect("put newest");

    bundle
        .db
        .touch_cache_entry("flow_oldest", 400)
        .expect("touch oldest");
    let report = bundle.enforce_cache_cap().expect("evict cache");
    assert_eq!(report.evicted_keys, vec!["flow_middle".to_string()]);
    assert_eq!(report.freed_bytes, 1_000);
    assert_eq!(report.remaining_bytes, 2_000);
    assert!(f1.exists());
    assert!(!f2.exists());
    assert!(f3.exists());

    let dummy_media = dir.path().join("sample.wav");
    fs::write(&dummy_media, b"RIFF0000WAVE").expect("write dummy");
    let ingested = bundle
        .ingest_file(
            &dummy_media,
            vel_project::MediaIngestMeta {
                kind: MediaKind::Audio,
                storage_mode: AssetStorageMode::LeaveInPlace,
                duration_us: 2_000_000,
                width: None,
                height: None,
                fps: None,
                is_vfr: false,
            },
        )
        .expect("ingest audio");

    bundle
        .db
        .insert_frame_pts_batch(&[
            FramePtsRecord {
                asset_id: ingested.asset.id.clone(),
                frame_index: 0,
                pts_us: 0,
                byte_offset: 0,
                is_keyframe: true,
            },
            FramePtsRecord {
                asset_id: ingested.asset.id.clone(),
                frame_index: 8,
                pts_us: 133_333,
                byte_offset: 4096,
                is_keyframe: true,
            },
        ])
        .expect("insert pts");
    let nearest = bundle
        .db
        .find_nearest_keyframe(&ingested.asset.id, 150_000)
        .expect("query keyframe")
        .expect("found keyframe");
    assert_eq!(nearest.frame_index, 8);

    let b1 = bundle.maybe_snapshot_backup(1_000, 2).expect("backup 1");
    assert!(b1.is_some());
    assert!(
        bundle
            .maybe_snapshot_backup(1_200, 2)
            .expect("skip backup")
            .is_none()
    );
    assert!(
        bundle
            .maybe_snapshot_backup(2_000, 2)
            .expect("backup 2")
            .is_some()
    );
    assert!(
        bundle
            .maybe_snapshot_backup(3_000, 2)
            .expect("backup 3")
            .is_some()
    );
    let backup_count = fs::read_dir(bundle.paths.backups_dir())
        .expect("read backups")
        .count();
    assert_eq!(backup_count, 2);

    assert!(verify_export_disk_space(dir.path(), 1_024).is_ok());
    let err =
        verify_export_disk_space(dir.path(), u64::MAX).expect_err("must reject impossible size");
    assert!(matches!(err, ProjectError::InsufficientDiskSpace { .. }));
}

#[test]
fn corrupted_project_json_recovers_from_backup_plus_wal_and_restores_snapshots() {
    let dir = TempDir::new().expect("temp dir");
    let bundle_dir = dir.path().join("CrashGuard.vproj");
    let mut bundle = ProjectBundle::create(&bundle_dir, "CrashGuard", 1920, 1080, Rational::FPS_60)
        .expect("create bundle");

    let snap_initial = bundle.create_backup_now(1_000, 10).expect("backup 1");
    assert_eq!(snap_initial.last_seq, 0);

    let marker_a = BeatMarker {
        id: "m_backup_base".to_string(),
        time_us: 1_000_000,
        kind: BeatKind::Kick,
        energy: 0.9,
        source: BeatSource::Manual,
    };
    bundle
        .commit_transaction(ProjectTransaction {
            seq: 1,
            label: "add base marker".to_string(),
            operations: vec![ProjectOp::UpsertBeatMarker { marker: marker_a }],
        })
        .expect("commit seq 1");
    let snap_mid = bundle.create_backup_now(2_000, 10).expect("backup 2");
    assert_eq!(snap_mid.last_seq, 1);

    let marker_b = BeatMarker {
        id: "m_wal_after_backup".to_string(),
        time_us: 2_000_000,
        kind: BeatKind::Drop,
        energy: 1.0,
        source: BeatSource::Manual,
    };
    bundle
        .record_wal_only(ProjectTransaction {
            seq: 2,
            label: "unflushed wal after backup".to_string(),
            operations: vec![ProjectOp::UpsertBeatMarker { marker: marker_b }],
        })
        .expect("record wal seq 2");

    fs::write(bundle.paths.project_json(), b"{corrupted json").expect("corrupt project.json");
    drop(bundle);

    let (mut recovered, replay, _) = ProjectBundle::open(&bundle_dir).expect("recover from backup");
    assert!(replay.recovered_from_backup);
    assert_eq!(replay.applied_transactions, 1);
    assert_eq!(recovered.project.last_seq, 2);
    assert_eq!(recovered.project.audio_sync.markers.len(), 2);

    let backups = recovered.list_backups().expect("list backups");
    assert!(backups.len() >= 2);
    recovered
        .restore_backup(&snap_initial.filename, 3_000)
        .expect("restore initial backup");
    assert_eq!(recovered.project.last_seq, 0);
    assert!(recovered.project.audio_sync.markers.is_empty());
}

#[test]
fn remove_asset_prunes_sqlite_index_and_cascades_pts_rows() {
    let dir = TempDir::new().expect("temp dir");
    let src = dir.path().join("removable_clip.mp4");
    fs::write(&src, vec![33u8; 180_000]).expect("write test media");

    let bundle_dir = dir.path().join("AssetManage.vproj");
    let mut bundle =
        ProjectBundle::create(&bundle_dir, "AssetManage", 1920, 1080, Rational::FPS_60)
            .expect("create bundle");
    let ingested = bundle
        .ingest_file(
            &src,
            vel_project::MediaIngestMeta {
                kind: MediaKind::Video,
                storage_mode: AssetStorageMode::CopyToBundle,
                duration_us: 2_000_000,
                width: Some(1920),
                height: Some(1080),
                fps: Some(Rational::FPS_60),
                is_vfr: false,
            },
        )
        .expect("ingest clip");

    bundle
        .db
        .insert_frame_pts_batch(&[FramePtsRecord {
            asset_id: ingested.asset.id.clone(),
            frame_index: 0,
            pts_us: 0,
            byte_offset: 0,
            is_keyframe: true,
        }])
        .expect("insert pts");
    assert_eq!(bundle.db.count_assets().expect("count assets before"), 1);

    bundle
        .commit_transaction(ProjectTransaction {
            seq: 1,
            label: "remove asset".to_string(),
            operations: vec![ProjectOp::RemoveAsset {
                asset_id: ingested.asset.id.clone(),
            }],
        })
        .expect("commit remove asset");

    assert!(!bundle.project.assets.contains_key(&ingested.asset.id));
    assert_eq!(bundle.db.count_assets().expect("count assets after"), 0);
    assert!(
        bundle
            .db
            .find_nearest_keyframe(&ingested.asset.id, 100_000)
            .expect("query cascaded pts")
            .is_none()
    );
}

#[test]
fn fcpxml_v11_export_includes_resources_spine_timemap_and_markers() {
    let dir = TempDir::new().expect("temp dir");
    let bundle_dir = dir.path().join("RoundTrip.vproj");
    let mut bundle = ProjectBundle::create(&bundle_dir, "RoundTrip", 2560, 1440, Rational::FPS_120)
        .expect("create bundle");

    let video_src = dir.path().join("clutch.mp4");
    fs::write(&video_src, b"dummy-video-bytes").expect("write video");
    let bgm_src = dir.path().join("drop.wav");
    fs::write(&bgm_src, b"RIFF0000WAVE").expect("write bgm");

    let v_asset = bundle
        .ingest_file(
            &video_src,
            vel_project::MediaIngestMeta {
                kind: MediaKind::Video,
                storage_mode: AssetStorageMode::CopyToBundle,
                duration_us: 4_000_000,
                width: Some(2560),
                height: Some(1440),
                fps: Some(Rational::FPS_120),
                is_vfr: false,
            },
        )
        .expect("ingest video")
        .asset;
    let a_asset = bundle
        .ingest_file(
            &bgm_src,
            vel_project::MediaIngestMeta {
                kind: MediaKind::Audio,
                storage_mode: AssetStorageMode::CopyToBundle,
                duration_us: 4_000_000,
                width: None,
                height: None,
                fps: None,
                is_vfr: false,
            },
        )
        .expect("ingest bgm")
        .asset;

    let video_track_id = bundle.project.tracks[1].id.clone();
    let project = Arc::make_mut(&mut bundle.project);
    project.audio_sync.bgm_asset_id = Some(a_asset.id);
    project.audio_sync.markers.push(BeatMarker {
        id: "m_kill_1".to_string(),
        time_us: 1_500_000,
        kind: BeatKind::Drop,
        energy: 0.95,
        source: BeatSource::AutoFft,
    });
    bundle
        .commit_transaction(ProjectTransaction {
            seq: 1,
            label: "add video clip".to_string(),
            operations: vec![ProjectOp::UpsertClip {
                track_id: video_track_id,
                clip: Clip {
                    id: "c_1".to_string(),
                    asset_id: Some(v_asset.id),
                    name: "ClutchAce".to_string(),
                    timeline_start_us: 0,
                    duration_us: 3_000_000,
                    source_in_us: 0,
                    velocity: VelocityConfig {
                        enabled: true,
                        keyframes: vec![
                            VelocityKeyframe {
                                id: "kf0".to_string(),
                                local_time_us: 0,
                                speed: 2.0,
                                handle_in: [0.33, 0.0],
                                handle_out: [0.33, 0.0],
                            },
                            VelocityKeyframe {
                                id: "kf1".to_string(),
                                local_time_us: 3_000_000,
                                speed: 0.5,
                                handle_in: [0.33, 0.0],
                                handle_out: [0.33, 0.0],
                            },
                        ],
                        ..VelocityConfig::default()
                    },
                    motion_blur: MotionBlurConfig::default(),
                    effects: Vec::new(),
                    volume_db: 0.0,
                    muted: false,
                    audio_muted: false,
                    opacity: 1.0,
                    blend_mode: vel_schema::LayerBlendMode::Normal,
                    markers: Vec::new(),
                    anchors: Vec::new(),
                    beat_pins: Vec::new(),
                    connected_to_beat_id: None,
                    adjust: Default::default(),
                },
            }],
        })
        .expect("commit clip");

    let xml_path = dir.path().join("RoundTrip.fcpxml");
    let xml = export_project_fcpxml(&bundle.project, Some(&bundle.paths), &xml_path)
        .expect("export fcpxml");
    assert!(xml_path.is_file());
    assert!(xml.contains("<fcpxml version=\"1.11\">"));
    assert!(xml.contains("width=\"2560\" height=\"1440\""));
    assert!(xml.contains("<asset-clip"));
    assert!(xml.contains("<timeMap>"));
    assert!(xml.contains("lane=\"-1\""));
    assert!(xml.contains("<marker"));
}

#[test]
fn new_schema_fields_roundtrip_and_legacy_json_loads_cleanly() {
    let dir = TempDir::new().expect("temp dir");
    let bundle_dir = dir.path().join("RoundtripSchema.vproj");
    let mut bundle =
        ProjectBundle::create(&bundle_dir, "RoundtripSchema", 1920, 1080, Rational::FPS_60)
            .expect("create bundle");

    let video_file = dir.path().join("frag.mp4");
    fs::write(&video_file, b"FTYPMP4-TEST-DATA").expect("write video");
    let v_asset = bundle
        .ingest_file(
            &video_file,
            vel_project::MediaIngestMeta {
                kind: MediaKind::Video,
                storage_mode: AssetStorageMode::CopyToBundle,
                duration_us: 10_000_000,
                width: Some(1920),
                height: Some(1080),
                fps: Some(Rational::FPS_60),
                is_vfr: false,
            },
        )
        .expect("ingest video")
        .asset;

    let bgm_file = dir.path().join("drop.wav");
    fs::write(&bgm_file, b"RIFF0000WAVE-TEST").expect("write bgm");
    let a_asset = bundle
        .ingest_file(
            &bgm_file,
            vel_project::MediaIngestMeta {
                kind: MediaKind::Audio,
                storage_mode: AssetStorageMode::CopyToBundle,
                duration_us: 90_000_000,
                width: None,
                height: None,
                fps: None,
                is_vfr: false,
            },
        )
        .expect("ingest bgm")
        .asset;

    let spec = vel_schema::AiRoughCutSpec {
        twixtor_depth: 0.78,
        whip_snap: 0.86,
        footage_mix: 0.42,
        impact_intensity: 0.65,
        auto_trim_bgm: true,
        sfx_punch_gain: 0.82,
        game_profile: Some(vel_schema::GameProfile::Valorant),
        ..vel_schema::AiRoughCutSpec::default()
    };
    let segment = vel_schema::FootageSegment {
        id: "ftg-1".to_string(),
        asset_id: v_asset.id.clone(),
        range_us: vel_schema::TimeRangeUs::new(1_000_000, 2_800_000),
        flow_coherence: 0.91,
        mean_flow_mag: 4.5,
        score: 0.88,
        entry_flow_xy: [3.2, 0.4],
        exit_flow_xy: [3.6, 0.2],
    };
    let audio_sync = vel_schema::AudioBeatTrack {
        bgm_asset_id: Some(a_asset.id.clone()),
        bpm: 142.0,
        trim_start_us: 32_000_000,
        trim_end_us: Some(48_000_000),
        fade_in_ms: 200,
        fade_out_ms: 800,
        sfx_punch_gain: 0.82,
        ..vel_schema::AudioBeatTrack::default()
    };

    bundle
        .commit_transaction(ProjectTransaction {
            seq: 1,
            label: "Persist new schema fields".to_string(),
            operations: vec![
                ProjectOp::SetAssetRole {
                    asset_id: v_asset.id.clone(),
                    clip_role: vel_schema::ClipRole::FootageClip,
                },
                ProjectOp::SetAssetFootageSegments {
                    asset_id: v_asset.id.clone(),
                    footage_segments: vec![segment.clone()],
                },
                ProjectOp::SetAssetSceneCuts {
                    asset_id: v_asset.id.clone(),
                    scene_cuts_us: vec![2_500_000, 6_400_000],
                },
                ProjectOp::SetOutputAspect {
                    aspect: vel_schema::OutputAspect::Vertical9x16,
                },
                ProjectOp::SetProjectLocale {
                    locale: vel_schema::UiLocale::Ko,
                },
                ProjectOp::SetAutoTwixtorSpec { spec: spec.clone() },
                ProjectOp::SetAudioBeatTrack {
                    audio_sync: audio_sync.clone(),
                },
            ],
        })
        .expect("commit");
    bundle.checkpoint().expect("checkpoint");
    drop(bundle);

    let (reopened, _, _) = ProjectBundle::open(&bundle_dir).expect("reopen");
    let p = &reopened.project;
    assert_eq!(p.meta.output_aspect, vel_schema::OutputAspect::Vertical9x16);
    assert_eq!((p.meta.width, p.meta.height), (1080, 1920));
    assert_eq!(p.ui_locale, vel_schema::UiLocale::Ko);
    assert_eq!(p.auto_twixtor_spec.as_ref(), Some(&spec));
    assert_eq!(p.audio_sync.trim_start_us, 32_000_000);
    assert_eq!(p.audio_sync.trim_end_us, Some(48_000_000));
    assert_eq!(p.audio_sync.fade_in_ms, 200);
    assert_eq!(p.audio_sync.fade_out_ms, 800);
    assert!((p.audio_sync.sfx_punch_gain - 0.82).abs() < 1e-5);
    assert_eq!(p.playback_end_us(), 16_000_000);
    let restored_v = &p.assets[&v_asset.id];
    assert_eq!(restored_v.clip_role, vel_schema::ClipRole::FootageClip);
    assert_eq!(restored_v.footage_segments, vec![segment]);
    assert_eq!(restored_v.scene_cuts_us, vec![2_500_000, 6_400_000]);

    let legacy_json = r#"{
        "schema_version": 1,
        "last_seq": 3,
        "meta": {
            "id": "proj-legacy",
            "name": "Legacy",
            "width": 1920,
            "height": 1080,
            "fps": { "num": 60, "den": 1 }
        },
        "assets": {
            "v1": {
                "id": "v1",
                "name": "old.mp4",
                "kind": "Video",
                "storage_mode": "LeaveInPlace",
                "original_path": "/tmp/old.mp4",
                "bundle_rel_path": null,
                "proxy_rel_path": null,
                "waveform_rel_path": null,
                "content_hash_xxh3": "abc",
                "file_size_bytes": 1024,
                "duration_us": 5000000,
                "width": 1920,
                "height": 1080,
                "fps": { "num": 60, "den": 1 },
                "is_vfr": false,
                "proxy_status": "None",
                "is_offline": false,
                "corrupt_intervals": []
            }
        },
        "audio_sync": {
            "bgm_asset_id": null,
            "offset_us": 0,
            "bpm": 128.0,
            "markers": []
        },
        "tracks": []
    }"#;
    let legacy: vel_schema::ProjectSchema =
        serde_json::from_str(legacy_json).expect("legacy json deserializes");
    assert_eq!(
        legacy.meta.output_aspect,
        vel_schema::OutputAspect::Landscape16x9
    );
    assert_eq!(legacy.ui_locale, vel_schema::UiLocale::System);
    assert!(legacy.auto_twixtor_spec.is_none());
    assert_eq!(legacy.assets["v1"].clip_role, vel_schema::ClipRole::Auto);
    assert!(legacy.assets["v1"].footage_segments.is_empty());
    assert!(legacy.assets["v1"].scene_cuts_us.is_empty());
    assert_eq!(legacy.audio_sync.trim_start_us, 0);
    assert_eq!(legacy.audio_sync.trim_end_us, None);
    assert!((legacy.audio_sync.sfx_punch_gain - 0.0).abs() < 1e-5);
}

#[test]
fn package_bundle_bit_compact_json_rename_and_orphan_compaction() {
    let dir = TempDir::new().expect("temp dir");
    let bundle_dir = dir.path().join("SinglePackage.vproj");
    let mut bundle =
        ProjectBundle::create(&bundle_dir, "SinglePackage", 1920, 1080, Rational::FPS_60)
            .expect("create bundle");

    #[cfg(target_os = "macos")]
    assert!(
        vel_project::has_macos_package_bundle_bit(&bundle_dir),
        "macOS .vproj bundle must have Finder kHasBundle package bit set"
    );

    let json_bytes = fs::read(bundle.paths.project_json()).expect("read project.json");
    assert!(
        !json_bytes.contains(&b'\n'),
        "compact project.json should omit pretty-print newlines"
    );

    let media_src = dir.path().join("clip.mp4");
    fs::write(&media_src, vec![0x42u8; 4096]).expect("write clip");
    let outcome = bundle
        .ingest_file(
            &media_src,
            vel_project::MediaIngestMeta {
                kind: MediaKind::Video,
                storage_mode: AssetStorageMode::CopyToBundle,
                duration_us: 5_000_000,
                width: Some(1920),
                height: Some(1080),
                fps: Some(Rational::FPS_60),
                is_vfr: false,
            },
        )
        .expect("ingest clip");
    let asset_id = outcome.asset.id.clone();
    let keep_rel = outcome
        .asset
        .bundle_rel_path
        .clone()
        .expect("bundle rel path");
    assert!(bundle.paths.root.join(&keep_rel).is_file());

    bundle
        .commit_transaction(ProjectTransaction {
            seq: 1,
            label: "Rename Asset".to_string(),
            operations: vec![ProjectOp::RenameAsset {
                asset_id: asset_id.clone(),
                name: "Ace_Renamed.mp4".to_string(),
            }],
        })
        .expect("rename asset");
    assert_eq!(bundle.project.assets[&asset_id].name, "Ace_Renamed.mp4");

    let orphan_media = bundle.paths.original_media_dir().join("orphan_unused.mp4");
    let orphan_proxy = bundle.paths.proxy_media_dir().join("orphan_proxy.mp4");
    fs::write(&orphan_media, vec![7u8; 8192]).expect("orphan media");
    fs::write(&orphan_proxy, vec![9u8; 4096]).expect("orphan proxy");

    let freed = bundle.compact().expect("compact bundle");
    assert!(
        freed >= 12_288,
        "expected orphaned files freed, got {freed}"
    );
    assert!(!orphan_media.exists());
    assert!(!orphan_proxy.exists());
    assert!(bundle.paths.root.join(&keep_rel).is_file());

    let (reopened, _, _) = ProjectBundle::open(&bundle_dir).expect("reopen bundle");
    assert_eq!(reopened.project.assets[&asset_id].name, "Ace_Renamed.mp4");
}

#[test]
fn wal_rejects_mismatched_envelope_seq_and_concurrent_atomic_writes_never_collide() {
    let dir = TempDir::new().expect("temp dir");
    let wal_path = dir.path().join("journal.wal");
    let tx = ProjectTransaction {
        seq: 7,
        label: "Tampered marker".to_string(),
        operations: vec![ProjectOp::UpsertBeatMarker {
            marker: BeatMarker {
                id: "bad_m".to_string(),
                time_us: 500_000,
                kind: BeatKind::Drop,
                energy: 1.0,
                source: BeatSource::Manual,
            },
        }],
    };
    let payload = serde_json::to_string(&tx).expect("serialize tx");
    let crc = crc32fast::hash(payload.as_bytes());
    let bad_envelope = serde_json::json!({
        "seq": 999,
        "crc32": crc,
        "payload": payload,
    });
    fs::write(&wal_path, format!("{bad_envelope}\n")).expect("write mismatched wal");

    let mut project = vel_schema::ProjectSchema::new("Original", 1920, 1080, Rational::FPS_60);
    let stats = vel_project::WalJournal::new(&wal_path)
        .replay_into(&mut project)
        .expect("replay mismatched wal");
    assert_eq!(stats.applied_transactions, 0);
    assert_eq!(stats.truncated_tail_lines, 1);
    assert!(project.audio_sync.markers.is_empty());

    let target = dir.path().join("concurrent.json");
    std::thread::scope(|scope| {
        for worker in 0..4u32 {
            let target_ref = &target;
            scope.spawn(move || {
                for iter in 0..25u32 {
                    let body = format!("{{\"worker\":{worker},\"iter\":{iter}}}");
                    vel_project::atomic_write_bytes(target_ref, body.as_bytes())
                        .expect("concurrent atomic write must not collide");
                }
            });
        }
    });
    let final_raw = fs::read_to_string(&target).expect("read final json");
    let parsed: serde_json::Value =
        serde_json::from_str(&final_raw).expect("final json must be valid");
    assert!(parsed.get("worker").is_some());
    for entry in fs::read_dir(dir.path()).expect("read dir").flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        assert!(!name.ends_with(".tmp"), "leaked temp file: {name}");
    }
}

#[test]
fn fcpxml_percent_encodes_unicode_urls_and_exports_split_bgm_audio_clips() {
    let dir = TempDir::new().expect("temp dir");
    let bundle_dir = dir.path().join("FcpUnicode.vproj");
    let mut bundle = ProjectBundle::create(&bundle_dir, "FcpUnicode", 1920, 1080, Rational::FPS_60)
        .expect("create bundle");
    let media_src = dir.path().join("클립 #1 100%.wav");
    fs::write(&media_src, b"RIFF0000WAVE").expect("write wav");
    let asset = bundle
        .ingest_file(
            &media_src,
            vel_project::MediaIngestMeta {
                kind: MediaKind::Audio,
                storage_mode: AssetStorageMode::LeaveInPlace,
                duration_us: 4_000_000,
                width: None,
                height: None,
                fps: None,
                is_vfr: false,
            },
        )
        .expect("ingest audio")
        .asset;

    let project = Arc::make_mut(&mut bundle.project);
    project.audio_sync.bgm_asset_id = Some(asset.id.clone());
    project.audio_sync.uses_track_clips = true;
    let audio_track = project
        .tracks
        .iter_mut()
        .find(|t| t.kind == vel_schema::TrackKind::Audio)
        .expect("audio track");
    audio_track.clips.push(Clip {
        id: "bgm-part-1".to_string(),
        asset_id: Some(asset.id),
        name: "BGM Part 1".to_string(),
        timeline_start_us: 500_000,
        duration_us: 1_500_000,
        source_in_us: 250_000,
        velocity: VelocityConfig::default(),
        motion_blur: MotionBlurConfig::default(),
        effects: Vec::new(),
        volume_db: 0.0,
        muted: false,
        audio_muted: false,
        opacity: 1.0,
        blend_mode: vel_schema::LayerBlendMode::Normal,
        markers: Vec::new(),
        anchors: Vec::new(),
        beat_pins: Vec::new(),
        connected_to_beat_id: None,
        adjust: Default::default(),
    });

    let xml = vel_project::render_project_fcpxml(&bundle.project, Some(&bundle.paths));
    assert!(
        xml.contains("%231%20100%25.wav"),
        "expected RFC 3986 percent-encoded URL in fcpxml:\n{xml}"
    );
    assert!(
        xml.contains("name=\"BGM Part 1\"") && xml.contains("lane=\"-1\""),
        "expected split BGM track clip exported on lane -1:\n{xml}"
    );

    let video_src = dir.path().join("frag_clip.mp4");
    fs::write(&video_src, b"FTYPMP4").expect("write mp4");
    let v_asset = bundle
        .ingest_file(
            &video_src,
            vel_project::MediaIngestMeta {
                kind: MediaKind::Video,
                storage_mode: AssetStorageMode::LeaveInPlace,
                duration_us: 4_000_000,
                width: Some(1920),
                height: Some(1080),
                fps: Some(Rational::FPS_60),
                is_vfr: false,
            },
        )
        .expect("ingest video")
        .asset;
    let project = Arc::make_mut(&mut bundle.project);
    let video_track = project
        .tracks
        .iter_mut()
        .find(|t| t.kind == vel_schema::TrackKind::Video)
        .expect("video track");
    video_track.clips.push(Clip {
        id: "v-base".to_string(),
        asset_id: Some(v_asset.id.clone()),
        name: "Base Clip".to_string(),
        timeline_start_us: 0,
        duration_us: 2_000_000,
        source_in_us: 0,
        velocity: VelocityConfig {
            enabled: true,
            keyframes: vec![
                VelocityKeyframe::linear(100_000, f32::NAN),
                VelocityKeyframe::linear(2_000_000, 1.5),
            ],
            ..VelocityConfig::default()
        },
        motion_blur: MotionBlurConfig::default(),
        effects: Vec::new(),
        volume_db: 0.0,
        muted: false,
        audio_muted: false,
        opacity: 1.0,
        blend_mode: vel_schema::LayerBlendMode::Normal,
        markers: Vec::new(),
        anchors: Vec::new(),
        beat_pins: Vec::new(),
        connected_to_beat_id: None,
        adjust: Default::default(),
    });
    video_track.clips.push(Clip {
        id: "v-overlay".to_string(),
        asset_id: Some(v_asset.id),
        name: "Overlay Clip".to_string(),
        timeline_start_us: 500_000,
        duration_us: 500_000,
        source_in_us: 0,
        velocity: VelocityConfig::default(),
        motion_blur: MotionBlurConfig::default(),
        effects: Vec::new(),
        volume_db: 0.0,
        muted: false,
        audio_muted: false,
        opacity: 1.0,
        blend_mode: vel_schema::LayerBlendMode::Normal,
        markers: Vec::new(),
        anchors: Vec::new(),
        beat_pins: Vec::new(),
        connected_to_beat_id: None,
        adjust: Default::default(),
    });
    video_track.clips.push(Clip {
        id: "v-no-asset".to_string(),
        asset_id: None,
        name: "Empty Clip".to_string(),
        timeline_start_us: 2_500_000,
        duration_us: 500_000,
        source_in_us: 0,
        velocity: VelocityConfig::default(),
        motion_blur: MotionBlurConfig::default(),
        effects: Vec::new(),
        volume_db: 0.0,
        muted: false,
        audio_muted: false,
        opacity: 1.0,
        blend_mode: vel_schema::LayerBlendMode::Normal,
        markers: Vec::new(),
        anchors: Vec::new(),
        beat_pins: Vec::new(),
        connected_to_beat_id: None,
        adjust: Default::default(),
    });
    let layered_xml = vel_project::render_project_fcpxml(&bundle.project, Some(&bundle.paths));
    assert!(!layered_xml.contains("NaN"), "FCPXML must not contain NaN");
    assert!(
        layered_xml.contains("<timept time=\"0s\" value=\"0s\""),
        "timeMap with t0 > 0 must anchor 0s:\n{layered_xml}"
    );
    assert!(
        layered_xml.contains("lane=\"1\" name=\"Overlay Clip\""),
        "overlapping video clip must export on lane 1:\n{layered_xml}"
    );
    assert!(
        !layered_xml.contains("Empty Clip"),
        "asset-less video clip must not reference format r1:\n{layered_xml}"
    );

    let project = Arc::make_mut(&mut bundle.project);
    project
        .tracks
        .iter_mut()
        .find(|t| t.kind == vel_schema::TrackKind::Video)
        .expect("video track")
        .solo = true;
    let solo_xml = vel_project::render_project_fcpxml(&bundle.project, Some(&bundle.paths));
    assert!(
        !solo_xml.contains("name=\"BGM Part 1\""),
        "solo on another track must exclude non-solo audio track from FCPXML:\n{solo_xml}"
    );

    let mut bgm_only = vel_schema::ProjectSchema::new("BgmOnly", 1920, 1080, Rational::FPS_60);
    bgm_only.assets.insert(
        "bgm".to_string(),
        vel_schema::MediaAsset {
            id: "bgm".to_string(),
            name: "bgm.wav".to_string(),
            kind: MediaKind::Audio,
            storage_mode: AssetStorageMode::LeaveInPlace,
            original_path: "/tmp/bgm.wav".to_string(),
            bundle_rel_path: None,
            proxy_rel_path: None,
            waveform_rel_path: None,
            thumbnail_rel_path: None,
            content_hash_xxh3: "0".to_string(),
            file_size_bytes: 1,
            duration_us: 4_000_000,
            width: None,
            height: None,
            fps: None,
            is_vfr: false,
            proxy_status: vel_schema::ProxyStatus::None,
            is_offline: false,
            corrupt_intervals: Vec::new(),
            game_profile: None,
            highlights: Vec::new(),
            clip_role: vel_schema::ClipRole::Auto,
            footage_segments: Vec::new(),
            scene_cuts_us: Vec::new(),
        },
    );
    bgm_only.audio_sync.bgm_asset_id = Some("bgm".to_string());
    let bgm_xml = vel_project::render_project_fcpxml(&bgm_only, None);
    assert!(
        bgm_xml.contains("<sequence format=\"r1\" duration=\"240/60s\""),
        "virtual-BGM-only FCPXML must export full 4s sequence duration:\n{bgm_xml}"
    );
}

#[test]
fn restore_backup_marks_deleted_external_media_offline() {
    let dir = TempDir::new().expect("temp dir");
    let bundle_dir = dir.path().join("RestoreOffline.vproj");
    let mut bundle =
        ProjectBundle::create(&bundle_dir, "RestoreOffline", 1920, 1080, Rational::FPS_60)
            .expect("create bundle");

    let ext_file = dir.path().join("external_clip.mp4");
    fs::write(&ext_file, b"external-media-bytes").expect("write external media");
    let asset = bundle
        .ingest_file(
            &ext_file,
            vel_project::MediaIngestMeta {
                kind: MediaKind::Video,
                storage_mode: AssetStorageMode::LeaveInPlace,
                duration_us: 2_000_000,
                width: Some(1920),
                height: Some(1080),
                fps: Some(Rational::FPS_60),
                is_vfr: false,
            },
        )
        .expect("ingest external")
        .asset;
    bundle.checkpoint().expect("checkpoint");
    let snap = bundle
        .create_backup_now(1_700_000_100, 10)
        .expect("create snapshot");

    fs::remove_file(&ext_file).expect("delete external source");
    bundle
        .restore_backup(&snap.filename, 1_700_000_200)
        .expect("restore backup");

    let restored = bundle
        .project
        .assets
        .get(&asset.id)
        .expect("restored asset present");
    assert!(
        restored.is_offline,
        "restoring a backup after external media deletion must immediately mark it offline"
    );
}
