-- Registry / upstream management fields aligned with MatrixHub "仓库管理".
ALTER TABLE upstreams ADD COLUMN IF NOT EXISTS description TEXT;
ALTER TABLE upstreams ADD COLUMN IF NOT EXISTS username TEXT;
ALTER TABLE upstreams ADD COLUMN IF NOT EXISTS insecure BOOLEAN NOT NULL DEFAULT FALSE;
