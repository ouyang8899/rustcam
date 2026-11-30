CREATE TABLE IF NOT EXISTS vision_nodes (
    node_id text PRIMARY KEY,
    base_url text NOT NULL DEFAULT '',
    task_token_enc text NOT NULL DEFAULT '',
    addr text NOT NULL,
    capacity integer NOT NULL DEFAULT 0,
    version text NOT NULL DEFAULT '',
    engines jsonb NOT NULL DEFAULT '[]'::jsonb,
    models jsonb NOT NULL DEFAULT '[]'::jsonb,
    capabilities jsonb NOT NULL DEFAULT '[]'::jsonb,
    state varchar(16) NOT NULL DEFAULT 'online',
    last_heartbeat timestamptz NOT NULL DEFAULT now(),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

ALTER TABLE vision_nodes ADD COLUMN IF NOT EXISTS base_url text NOT NULL DEFAULT '';
ALTER TABLE vision_nodes ADD COLUMN IF NOT EXISTS task_token_enc text NOT NULL DEFAULT '';

CREATE TABLE IF NOT EXISTS vision_analyses (
    id bigserial PRIMARY KEY,
    task_id varchar(128) NOT NULL,
    node_id varchar(128) NOT NULL,
    device_tag varchar(128) NOT NULL DEFAULT '',
    channel_tag varchar(128) NOT NULL DEFAULT '',
    kind varchar(16) NOT NULL DEFAULT 'live',
    ts timestamptz NOT NULL,
    metrics jsonb NOT NULL DEFAULT '{}'::jsonb,
    detections jsonb NOT NULL DEFAULT '[]'::jsonb,
    events jsonb NOT NULL DEFAULT '[]'::jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (task_id, ts)
);

CREATE INDEX IF NOT EXISTS idx_vision_analyses_device_time ON vision_analyses (device_tag, ts DESC);
CREATE INDEX IF NOT EXISTS idx_vision_analyses_task_time ON vision_analyses (task_id, ts DESC);
CREATE INDEX IF NOT EXISTS idx_vision_nodes_state ON vision_nodes (state, last_heartbeat DESC);
DROP INDEX IF EXISTS idx_vision_nodes_tag;
ALTER TABLE vision_nodes DROP COLUMN IF EXISTS tag;
