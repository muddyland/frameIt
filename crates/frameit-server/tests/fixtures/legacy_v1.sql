-- Made by make_legacy_v1.py. Do not edit.
BEGIN TRANSACTION;
CREATE TABLE admin_user (
	id INTEGER NOT NULL, 
	username VARCHAR(64) NOT NULL, 
	password_hash VARCHAR(256) NOT NULL, 
	PRIMARY KEY (id), 
	UNIQUE (username)
);
INSERT INTO "admin_user" VALUES(1,'admin','scrypt:32768:8:1$04BKhdYKGPiDBrqp$deafcfe118f3eea575a53cb21141198f9b31bb8de0b464d5ed367218a372937984ff0daa72448dad4ec9f66b00e0b8f13df7ef5d365902d9d8f716027b4c57d0');
CREATE TABLE frame (
	id INTEGER NOT NULL, 
	ip VARCHAR(45) NOT NULL, 
	name VARCHAR(255), 
	last_seen DATETIME, 
	rotation INTEGER, 
	interval_seconds INTEGER, 
	content_mode VARCHAR(10), 
	pinned_type VARCHAR(10), 
	pinned_id INTEGER, 
	agent_url VARCHAR(255), 
	agent_token VARCHAR(64), 
	agent_secret VARCHAR(64), 
	agent_last_seen DATETIME, 
	agent_version VARCHAR(12), 
	pending_command VARCHAR(20), 
	show_now_playing BOOLEAN, 
	PRIMARY KEY (id), 
	UNIQUE (ip)
);
INSERT INTO "frame" VALUES(1,'192.0.2.1','Living room','2026-12-20 11:59:00.000000',90,45,'pool',NULL,NULL,'http://192.0.2.1:5001','befdaec06328effc23dbdbe5ca0c556527cd1e4cdcf2371db632191408e12aad','09cdafb2261e1b47c926724896eeca800560f808341e9f9d498a226b2ebd358a','2026-12-20 11:59:00.000000','abcdef123456','next',1);
INSERT INTO "frame" VALUES(2,'192.0.2.2','hall','2026-12-20 11:58:00.000000',0,600,'pinned','poster',1,'http://192.0.2.2:5001','128ab55568be393ee24d8abe05f782c59fff74c26ee655209bcea89a4bee46a4','feb1853a9699cb4bc737f1197e7fa562dc469d64a3a338430eda82ab147e51bc','2026-12-20 11:58:00.000000','abcdef123456',NULL,0);
INSERT INTO "frame" VALUES(3,'192.0.2.3','','2026-12-20 11:57:00.000000',180,90,'pinned','trailer',1,'http://192.0.2.3:5001','5406fcc202ca20f0723b45a23d4f793ef0611aee147762b35d0b16250453e33f','408f256eb5718f8ac9c1f7cff026c725a4a10631663dda70fb773e582878c9a7','2026-12-20 11:57:00.000000','abcdef123456',NULL,0);
CREATE TABLE frame_log (
	id INTEGER NOT NULL, 
	frame_id INTEGER NOT NULL, 
	content_type VARCHAR(10) NOT NULL, 
	content_id INTEGER NOT NULL, 
	shown_at DATETIME, 
	PRIMARY KEY (id), 
	FOREIGN KEY(frame_id) REFERENCES frame (id)
);
INSERT INTO "frame_log" VALUES(1,1,'poster',1,'2026-11-20 11:59:59.123456');
INSERT INTO "frame_log" VALUES(2,2,'poster',1,'2026-11-05 12:00:00.123456');
INSERT INTO "frame_log" VALUES(3,3,'trailer',1,'2025-11-15 12:00:00.123456');
INSERT INTO "frame_log" VALUES(4,1,'trailer',1,'2026-11-20 12:00:01.123456');
INSERT INTO "frame_log" VALUES(5,2,'poster',1,'2026-12-18 12:00:00.123456');
INSERT INTO "frame_log" VALUES(6,3,'trailer',1,'2026-12-20 11:55:00.123456');
CREATE TABLE now_playing (
	id INTEGER NOT NULL, 
	state VARCHAR(10) NOT NULL, 
	entity_id VARCHAR(255), 
	title VARCHAR(255), 
	artist VARCHAR(255), 
	album VARCHAR(255), 
	image_filename VARCHAR(255), 
	updated_at DATETIME, 
	PRIMARY KEY (id)
);
INSERT INTO "now_playing" VALUES(1,'paused','media_player.living_room','Só Danço Samba','João d''Ávila','Getz/Gilberto','now_playing/current.jpg','2026-12-20 11:59:30.999999');
CREATE TABLE poster (
	id INTEGER NOT NULL, 
	filename VARCHAR(255) NOT NULL, 
	title_above VARCHAR(255), 
	title_below VARCHAR(255), 
	sort_order INTEGER, 
	active BOOLEAN, 
	created_at DATETIME, 
	PRIMARY KEY (id)
);
INSERT INTO "poster" VALUES(1,'be9cd0bab6024c97a332e82a329a3e5d_Blade_Runner_1982.jpg','Now Playing','Só hoje',1,1,'2026-09-11 11:59:59.999999');
INSERT INTO "poster" VALUES(2,'76ed0eff4ee544be80d043a526e5e5f2_alien.png',NULL,NULL,0,0,'2026-09-11 11:59:58.999999');
CREATE TABLE registration_token (
	id INTEGER NOT NULL, 
	token VARCHAR(64) NOT NULL, 
	created_at DATETIME, 
	used_at DATETIME, 
	frame_id INTEGER, 
	PRIMARY KEY (id), 
	UNIQUE (token), 
	FOREIGN KEY(frame_id) REFERENCES frame (id)
);
INSERT INTO "registration_token" VALUES(1,'befdaec06328effc23dbdbe5ca0c556527cd1e4cdcf2371db632191408e12aad','2026-10-11 12:00:00.000000','2026-10-12 12:00:00.000000',1);
INSERT INTO "registration_token" VALUES(2,'128ab55568be393ee24d8abe05f782c59fff74c26ee655209bcea89a4bee46a4','2026-10-11 12:00:00.000000','2026-10-12 12:00:00.000000',2);
INSERT INTO "registration_token" VALUES(3,'5406fcc202ca20f0723b45a23d4f793ef0611aee147762b35d0b16250453e33f','2026-10-11 12:00:00.000000','2026-10-12 12:00:00.000000',3);
INSERT INTO "registration_token" VALUES(4,'3e6bbc46f03086c33a9111bd5e293912a7170730f52a2c439d8d2131de472d9b','2026-10-11 12:00:00.000000',NULL,NULL);
CREATE TABLE settings (
	id INTEGER NOT NULL, 
	default_title_above VARCHAR(255), 
	default_title_below VARCHAR(255), 
	default_interval_seconds INTEGER NOT NULL, 
	default_rotation INTEGER NOT NULL, 
	default_content_mode VARCHAR(10) NOT NULL, 
	default_pinned_type VARCHAR(10), 
	default_pinned_id INTEGER, 
	pool_order VARCHAR(10) NOT NULL, 
	trailer_weight_percent INTEGER, 
	dashboard_refresh_seconds INTEGER NOT NULL, 
	signal_poll_seconds INTEGER NOT NULL, 
	log_retention_days INTEGER, 
	default_title_above_options TEXT, 
	default_title_below_options TEXT, 
	strict_agent_auth BOOLEAN NOT NULL, 
	strict_frame_auth BOOLEAN NOT NULL, 
	allow_bypass_frames BOOLEAN NOT NULL, 
	now_playing_webhook_token VARCHAR(64), 
	now_playing_stale_seconds INTEGER NOT NULL, 
	PRIMARY KEY (id)
);
INSERT INTO "settings" VALUES(1,'Tonight','Bring popcorn, it''s free',90,270,'pinned','poster',2,'sequential',35,45,3,60,'Tonight
Demnächst','Só aqui',1,1,1,'f3242b62b4cef79a53e5144c08042994fa02ea1747ca3ed2eeed173d61d8b37b',240);
CREATE TABLE trailer (
	id INTEGER NOT NULL, 
	youtube_id VARCHAR(11) NOT NULL, 
	title VARCHAR(255) NOT NULL, 
	active BOOLEAN, 
	created_at DATETIME, 
	cache_status VARCHAR(12), 
	cached_filename VARCHAR(24), 
	download_attempts INTEGER NOT NULL, 
	last_attempt_at DATETIME, 
	last_error VARCHAR(255), 
	PRIMARY KEY (id), 
	UNIQUE (youtube_id)
);
INSERT INTO "trailer" VALUES(1,'dQw4w9WgXcQ','Cached trailer',1,'2026-09-21 11:59:59.250000','ready','dQw4w9WgXcQ.mp4',1,'2026-10-01 11:59:59.999999',NULL);
INSERT INTO "trailer" VALUES(2,'HOfdboHvshg','Failed trailer',0,'2026-09-21 11:59:58.250000','error',NULL,1,'2026-10-01 11:59:58.999999','HTTP Error 403: Forbidden');
CREATE INDEX ix_framelog_frame_shown ON frame_log (frame_id, shown_at);
CREATE INDEX ix_framelog_shown ON "frame_log" (shown_at);
CREATE INDEX ix_trailer_cache_status ON "trailer" (cache_status);
COMMIT;
