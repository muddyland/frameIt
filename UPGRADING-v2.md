# Upgrading from FrameIT v1 to v2

v2 is a new server and a new agent for the Pis. It uses the same volumes and the
same `secret.key` as v1. On its first start it copies v1's database, `frameit.db`,
into its own, `frameit-v2.db`. It never changes `frameit.db`, so you can go back.

You need a few minutes per Pi. A frame shows nothing new from the moment v1 stops
until the installer has run on its Pi.

## 1. Bring v1 up to date

The import reads the database of the newest v1. If yours is older, start the
newest v1 image once: it updates the database. Otherwise the import stops with a
message that says so, and changes nothing.

## 2. Stop v1 and back up

Stop the v1 container and leave it stopped: what v1 writes after the import isn't
in v2. The import doesn't run while v1 has the database open.

Then copy all three volumes: `config` (the database and `secret.key`), `images`
and `videos`. The import also makes a backup of the database, but not of the
pictures, and only next to the original.

```bash
docker compose stop
sudo cp -a /path/to/your/frameit/data /path/to/your/frameit/data-v1
```

## 3. Look at what will be imported (optional)

This changes nothing:

```bash
docker run --rm -v /path/to/config:/frameit/config <v2 image> import-legacy --dry-run
```

`docker run` starts the image as uid 10001, which owns the files of a v1
container. Lines that begin with `warning:` are about things that will be
different in v2.

## 4. Deploy v2

Change the image to v2, keep the volumes, and start it. The log says what was
imported, and so does the file `IMPORTED_FROM_V1` next to the database.

| | |
|---|---|
| Admin user and password | Kept |
| Settings | Kept, except the three security switches: v2 always requires what they turned on |
| Posters and trailers | Kept, with the videos that are cached already |
| Frames | Name, rotation, interval, content, pinned item and *show now playing* |
| Now playing | Kept, with its token: Home Assistant's updates are still accepted |
| History | The last 30 days |
| Registration tokens and agent credentials | Not imported: the v2 agent gets its own |

If the import fails, the server says why and exits. It hasn't changed anything
then, and tries again on the next start.

## 5. Sign in

Use the same user name and password as before.

## 6. Run the installer on every Pi

The frames are listed, but without an agent, until the v2 installer has run on
their Pi. In the admin UI, open **Frames**. For each frame, open the menu (⋮),
choose **Re-enroll this frame** and generate a token. The frame then keeps its id,
name and settings. A token from **Add frame** makes a new frame instead.

The same through the API, with an API token from `POST /api/api-tokens`.
`GET /api/frames` lists the ids.

```bash
curl -X POST https://your-server/api/enrollment-tokens \
  -H "Authorization: Bearer $FRAMEIT_API_TOKEN" \
  -H "Content-Type: application/json" -d '{"frame_id": 1}'
```

Run the install command (`install_command` in the API's answer) on the frame's Pi within 24 hours.

## Going back to v1

1. Stop v2.
2. Start the v1 image again, on the same volumes. `frameit.db` is as v1 left it.
   If you need the backup instead, copy `frameit.db.v1-backup-<time>` over
   `frameit.db`. If there is a `frameit.db.v1-backup-<time>-wal`, copy that over
   `frameit.db-wal`; if not, delete `frameit.db-wal`. Delete `frameit.db-shm`.
3. Run the v1 installer on every Pi that already has the v2 agent, with a token
   from v1.

Changes made in v2 aren't in v1. Posters and trailers that were deleted in v2 are
still listed there, but their files are gone: restore `images` and `videos` from
your own backup.

## Importing again

The import runs only while there is no `frameit-v2.db`. To start over, stop v2,
delete `frameit-v2.db` (everything done in v2 is lost) and start it again.
`IMPORTED_FROM_V1` is only information, deleting it does nothing.

Once you are sure that you stay with v2, you can delete `frameit.db`,
`frameit.db-wal`, `frameit.db-shm` and the `frameit.db.v1-backup-*` files. They
contain v1's agent credentials and password hash, and the now-playing token in
plain text. v2 still accepts that token. To end it, choose **Regenerate token**
under **Settings**, **Now Playing**, and enter the new token in Home Assistant.

Delete the copy from step 2, `/path/to/your/frameit/data-v1`, too. It holds the
same database, and `secret.key`, which v2 still uses: every frame's token is
derived from it, and **Regenerate token** doesn't change that. Keep the
`secret.key` in `config`: v2 needs it.
