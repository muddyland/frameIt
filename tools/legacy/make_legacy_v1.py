#!/usr/bin/env python3
"""Writes legacy_v1.sql: a FrameIT v1 database, made by FrameIT v1 itself.

tests/legacy_import.rs imports it. The rows come out of v1's own code (its
endpoints through the Flask test client, and its download bookkeeping), so the
importer is tested against what v1 stores and not against what somebody
remembers of it. Only the timestamps are set afterwards, to fixed values: the
import looks at the age of the frame log.

Every credential in the dump is made up here and is worth nothing.

v1's code is no longer in the tree. The last commit that has it is f444a2f, and
the committed dump was made with that code. Nothing in CI runs this. To make the
dump again, with the versions v1 shipped:

    git worktree add --detach ../frameit-v1 f444a2f
    pip install -r ../frameit-v1/requirements.lock
    python tools/legacy/make_legacy_v1.py ../frameit-v1 [output file]
"""
import io
import os
import sqlite3
import sys
import tempfile
from contextlib import closing
from datetime import datetime, timedelta
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]

if len(sys.argv) not in (2, 3) or not (Path(sys.argv[1]) / 'main.py').is_file():
    sys.exit('usage: make_legacy_v1.py <checkout that has v1, e.g. f444a2f> [output file]')
V1 = Path(sys.argv[1]).resolve()
OUT = (Path(sys.argv[2]).resolve() if len(sys.argv) == 3
       else REPO / 'crates/frameit-server/tests/fixtures/legacy_v1.sql')

# v1 reads these at import, and makes ./static/dist in the working directory.
WORK = Path(tempfile.mkdtemp(prefix='frameit_v1_'))
os.chdir(WORK)
for name in ('DATA_DIR', 'IMAGES_DIR', 'VIDEOS_DIR'):
    os.environ[name] = str(WORK / name.lower())
os.environ['FRAMEIT_DISABLE_WORKERS'] = '1'
os.environ.pop('SECRET_KEY', None)
sys.path.insert(0, str(V1))

import main  # noqa: E402  pylint: disable=wrong-import-position
from models import (  # noqa: E402  pylint: disable=wrong-import-position
    AdminUser, Frame, FrameLog, NowPlaying, Poster, RegistrationToken, Trailer, db)

USERNAME, PASSWORD = 'admin', 'legacy-password'
JPEG = b'\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00' + bytes(32)
PNG = b'\x89PNG\r\n\x1a\n' + bytes(40)

# The test imports as of 2026-12-20 12:00:00 UTC (`NOW` there).
NOW = datetime(2026, 12, 20, 12, 0, 0)


class Client:
    """A signed-in browser: sends the session's CSRF token along."""

    def __init__(self):
        self.http = main.app.test_client()

    def csrf_token(self):
        # Every page carries one, setup before there is an admin included.
        # Signing in replaces it.
        self.http.get('/admin', follow_redirects=True)
        with self.http.session_transaction() as session:
            return session['_csrf']

    def call(self, method, url, expect=200, **kwargs):
        headers = {'X-CSRF-Token': self.csrf_token(), **kwargs.pop('headers', {})}
        resp = self.http.open(url, method=method, headers=headers, **kwargs)
        if resp.status_code != expect:
            sys.exit(f'{method} {url}: {resp.status_code} {resp.get_data(as_text=True)[:300]}')
        return resp.get_json(silent=True)


def seed(client):
    client.call('POST', '/admin/setup', expect=302,
                data={'username': USERNAME, 'password': PASSWORD, 'confirm': PASSWORD})

    # Everything the settings page can change, away from its default.
    client.call('PATCH', '/api/settings', json={
        'default_title_above': 'Tonight', 'default_title_below': "Bring popcorn, it's free",
        'default_interval_seconds': 90, 'default_rotation': 270,
        'default_content_mode': 'pinned', 'default_pinned_type': 'poster', 'default_pinned_id': 2,
        'pool_order': 'sequential', 'trailer_weight_percent': 35,
        'dashboard_refresh_seconds': 45, 'signal_poll_seconds': 3, 'log_retention_days': 60,
        'default_title_above_options': 'Tonight\nDemnächst', 'default_title_below_options': 'Só aqui',
        'strict_agent_auth': True, 'strict_frame_auth': True, 'allow_bypass_frames': True,
        'now_playing_stale_seconds': 240,
    })

    posters = [
        client.call('POST', '/api/posters/upload', expect=201, content_type='multipart/form-data',
                    data={'file': (io.BytesIO(data), filename), **fields})
        for data, filename, fields in (
            (JPEG, 'Blade Runner (1982).jpg', {'title_above': 'Now Playing', 'title_below': 'Só hoje'}),
            (PNG, 'alien.png', {'active': 'false'}),
        )
    ]
    client.call('POST', '/api/posters/reorder', json=[
        {'id': posters[1]['id'], 'sort_order': 0}, {'id': posters[0]['id'], 'sort_order': 1}])

    # One cached, one that failed: v1's download worker without the download.
    for youtube_id, title in (('dQw4w9WgXcQ', 'Cached trailer'), ('HOfdboHvshg', 'Failed trailer')):
        client.call('POST', '/api/trailers', expect=201, json={'url': youtube_id, 'title': title})
    with main.app.app_context():
        for youtube_id in ('dQw4w9WgXcQ', 'HOfdboHvshg'):
            assert main._claim_download(youtube_id)  # pylint: disable=protected-access
        main._finish_download(  # pylint: disable=protected-access
            'dQw4w9WgXcQ', 'ready', filename='dQw4w9WgXcQ.mp4')
        main._finish_download(  # pylint: disable=protected-access
            'HOfdboHvshg', 'error', error='HTTP Error 403: Forbidden')
    client.call('PATCH', '/api/trailers/2', json={'active': False})

    # Three Pis register. The last one has no usable hostname, so v1 stores an
    # empty name and shows its address instead.
    for number, hostname in enumerate(('living-room', 'hall', ''), start=1):
        token = client.call('POST', '/api/tokens', expect=201)['token']
        reply = client.call('POST', '/api/agents/register',
                            json={'token': token, 'hostname': hostname, 'supports_secret': True},
                            environ_base={'REMOTE_ADDR': f'192.0.2.{number}'})
        assert reply['frame_id'] == number
        client.call('POST', f'/api/agents/{number}/heartbeat', json={'version': 'abcdef123456'},
                    headers={'Authorization': f"Bearer {reply['agent_secret']}"})
    client.call('POST', '/api/tokens', expect=201)  # never used
    client.call('PATCH', '/api/frames/1', json={
        'name': 'Living room', 'rotation': 90, 'interval_seconds': 45, 'content_mode': 'pool',
        'pinned_type': '', 'pinned_id': None, 'show_now_playing': True})
    client.call('PATCH', '/api/frames/2', json={
        'rotation': 0, 'interval_seconds': 600,
        'content_mode': 'pinned', 'pinned_type': 'poster', 'pinned_id': 1})
    client.call('PATCH', '/api/frames/3', json={
        'rotation': 180, 'content_mode': 'pinned', 'pinned_type': 'trailer', 'pinned_id': 1})

    # Every frame shows something, twice.
    with main.app.app_context():
        frame_tokens = {n: main.frame_token(n) for n in (1, 2, 3)}
    for _ in range(2):
        for number, frame_token in frame_tokens.items():
            client.call('GET', f'/api/frames/{number}/next', headers={'X-Frame-Token': frame_token})
        with main.app.app_context():  # out of the 2-second duplicate guard
            for log in FrameLog.query.all():
                log.shown_at -= timedelta(minutes=5)
            db.session.commit()

    token = client.call('POST', '/api/settings/now-playing-token')['token']
    client.call('POST', '/api/now-playing', headers={'Authorization': f'Bearer {token}'},
                content_type='multipart/form-data',
                data={'state': 'paused', 'entity_id': 'media_player.living_room', 'title': 'Só Danço Samba',
                      'artist': "João d'Ávila", 'album': 'Getz/Gilberto',
                      'image': (io.BytesIO(JPEG), 'cover.jpg')})


def fix_times():
    """Fixed timestamps, microseconds included as v1 stores them."""
    at = timedelta
    for row in Poster.query.all():
        row.created_at = NOW - at(days=100, seconds=row.id) + at(microseconds=999999)
    for row in Trailer.query.all():
        row.created_at = NOW - at(days=90, seconds=row.id) + at(microseconds=250000)
        row.last_attempt_at = NOW - at(days=80, seconds=row.id) + at(microseconds=999999)
    for row in Frame.query.all():
        row.last_seen = row.agent_last_seen = NOW - at(minutes=row.id)
    for row in RegistrationToken.query.all():
        row.created_at = NOW - at(days=70)
        row.used_at = row.used_at and NOW - at(days=69)
    NowPlaying.query.one().updated_at = NOW - at(seconds=30) + at(microseconds=999999)
    # Per frame one row from before the 30 days and one from within. The first
    # frame's two are one second to either side of the limit.
    logs = FrameLog.query.order_by(FrameLog.id).all()
    assert [log.frame_id for log in logs] == [1, 2, 3, 1, 2, 3]
    ages = (at(days=30, seconds=1), at(days=45), at(days=400),
            at(days=30, seconds=-1), at(days=2), at(minutes=5))
    for log, age in zip(logs, ages):
        log.shown_at = NOW - age + at(microseconds=123456)
    db.session.commit()


def run():
    with main.app.app_context():
        main.init_database()
    seed(Client())
    with main.app.app_context():
        fix_times()
        assert AdminUser.query.one().password_hash.startswith('scrypt:')
        db.session.remove()
        db.engine.dispose()
    with closing(sqlite3.connect(WORK / 'data_dir' / 'frameit.db')) as conn:
        dump = '\n'.join(conn.iterdump())
        tables = [row[0] for row in conn.execute(
            "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")]
        for table in tables:
            print(f'{table}: {conn.execute(f"SELECT COUNT(*) FROM {table}").fetchone()[0]}')
    OUT.write_text(f'-- Made by {Path(__file__).name}. Do not edit.\n{dump}\n', encoding='utf-8')
    print(f'wrote {OUT} ({OUT.stat().st_size} bytes)')


if __name__ == '__main__':
    run()
