-- Sign-in with an OpenID Connect provider (src/oidc/).
--
-- `public_url` is where people open FrameIT, as an origin. The redirect URL is
-- built from it and never from a request's headers, which a client can forge.
--
-- `oidc_client_secret` is encrypted with a key derived from the secret key, not
-- hashed like the tokens: the server has to send it to the provider. A copy of
-- the database alone doesn't reveal it.
ALTER TABLE settings ADD COLUMN public_url TEXT;
ALTER TABLE settings ADD COLUMN oidc_enabled INTEGER NOT NULL DEFAULT 0 CHECK (oidc_enabled IN (0, 1));
ALTER TABLE settings ADD COLUMN oidc_issuer TEXT;
ALTER TABLE settings ADD COLUMN oidc_client_id TEXT;
ALTER TABLE settings ADD COLUMN oidc_client_secret TEXT;
ALTER TABLE settings ADD COLUMN oidc_display_name TEXT NOT NULL DEFAULT 'SSO';
ALTER TABLE settings ADD COLUMN oidc_scopes TEXT NOT NULL DEFAULT 'openid email profile';
-- One entry per line. Both empty: nobody may sign in this way.
ALTER TABLE settings ADD COLUMN oidc_allowed_users TEXT;
ALTER TABLE settings ADD COLUMN oidc_allowed_groups TEXT;

-- Who signed in through the provider. There are no accounts behind these: the
-- row keeps what the provider said about the person, and every request compares
-- that with the lists above.
CREATE TABLE oidc_session (
    token_hash TEXT    PRIMARY KEY,      -- sha256 hex of the cookie's token
    csrf       TEXT    NOT NULL,
    issuer     TEXT    NOT NULL,
    client_id  TEXT    NOT NULL,
    subject    TEXT    NOT NULL,
    name       TEXT    NOT NULL,         -- for display and the log only
    email      TEXT,                     -- only one the provider has verified
    groups     TEXT    NOT NULL,         -- JSON array of names
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    expires_at INTEGER NOT NULL
);
