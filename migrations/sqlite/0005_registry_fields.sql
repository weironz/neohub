-- Registry / upstream management fields aligned with MatrixHub "仓库管理":
-- description, basic-auth username (secret stays encrypted in auth_token_enc)
-- and TLS certificate verification toggle (insecure = 1 disables verification).
ALTER TABLE upstreams ADD COLUMN description TEXT;
ALTER TABLE upstreams ADD COLUMN username TEXT;
ALTER TABLE upstreams ADD COLUMN insecure INTEGER NOT NULL DEFAULT 0 CHECK (insecure IN (0, 1));
