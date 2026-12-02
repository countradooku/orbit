-- A trimmed T3 Code `statev2.sqlite` (orchestration V2 tables, as its
-- migration 055 makes them), for the import tests. Build it with
-- `sqlite3 statev2.sqlite < statev2.sql`.
CREATE TABLE projection_projects (
  project_id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  workspace_root TEXT NOT NULL,
  default_model TEXT,
  scripts_json TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  deleted_at TEXT
);
CREATE TABLE orchestration_v2_projection_threads (
  thread_id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  title TEXT NOT NULL,
  default_provider TEXT NOT NULL,
  runtime_mode TEXT NOT NULL,
  interaction_mode TEXT NOT NULL,
  active_provider_thread_id TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  archived_at TEXT,
  deleted_at TEXT,
  payload_json TEXT NOT NULL
);
CREATE TABLE orchestration_v2_projection_messages (
  message_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL,
  run_id TEXT,
  node_id TEXT,
  role TEXT NOT NULL,
  streaming INTEGER NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  payload_json TEXT NOT NULL
);

INSERT INTO projection_projects VALUES
  ('p1', 'shop', '/code/shop', NULL, '[]', '2026-10-01T10:00:00.000Z', '2026-10-01T10:00:00.000Z', NULL);

INSERT INTO orchestration_v2_projection_threads VALUES
  ('t-new', 'p1', 'Ship the checkout page', 'codex', 'full-access', 'default', NULL,
   '2026-11-01T09:00:00.000Z', '2026-11-20T18:30:00.000Z', NULL, NULL, '{"model":"gpt-5.1"}'),
  ('t-old', 'p1', 'Old idea', 'claudeAgent', 'approval-required', 'default', NULL,
   '2026-10-02T09:00:00.000Z', '2026-10-02T09:30:00.000Z', '2026-10-03T00:00:00.000Z', NULL, '{}'),
  ('t-gone', 'p1', 'Deleted', 'codex', 'full-access', 'default', NULL,
   '2026-10-05T09:00:00.000Z', '2026-10-05T09:30:00.000Z', NULL, '2026-10-06T00:00:00.000Z', '{}'),
  ('t-empty', 'p1', 'Nothing said', 'codex', 'full-access', 'default', NULL,
   '2026-10-07T09:00:00.000Z', '2026-10-07T09:30:00.000Z', NULL, NULL, '{}');

INSERT INTO orchestration_v2_projection_messages VALUES
  ('m1', 't-new', NULL, NULL, 'user', 0, '2026-11-01T09:00:00.000Z', '2026-11-01T09:00:00.000Z', '{"text":"Build the checkout page"}'),
  ('m2', 't-new', NULL, NULL, 'assistant', 0, '2026-11-01T09:05:00.000Z', '2026-11-01T09:05:00.000Z', '{"text":"Done: it''s at /checkout."}'),
  ('m3', 't-new', NULL, NULL, 'system', 0, '2026-11-01T09:06:00.000Z', '2026-11-01T09:06:00.000Z', '{"text":"(notice)"}'),
  ('m4', 't-new', NULL, NULL, 'user', 0, '2026-11-20T18:30:00.000Z', '2026-11-20T18:30:00.000Z', '{"text":"Ship it"}'),
  ('m5', 't-old', NULL, NULL, 'user', 0, '2026-10-02T09:00:00.000Z', '2026-10-02T09:00:00.000Z', '{"text":"An idea"}'),
  ('m6', 't-gone', NULL, NULL, 'user', 0, '2026-10-05T09:00:00.000Z', '2026-10-05T09:00:00.000Z', '{"text":"Gone"}');
