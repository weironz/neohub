-- Robot accounts (CI / automation machine identities)
-- A robot is simply a users row with is_robot = TRUE; it reuses access_tokens
-- (user_id -> users.id, ON DELETE CASCADE) and project_members for RBAC.
-- `description` is a free-form label for the robot's purpose (NULL for humans).

ALTER TABLE users ADD COLUMN is_robot BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE users ADD COLUMN description TEXT;

CREATE INDEX IF NOT EXISTS idx_users_is_robot ON users(is_robot) WHERE is_robot;
