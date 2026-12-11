#!/usr/bin/env python3
"""Consolidate the verified Private Reader sources into one read-only database."""
import argparse
import gzip
import hashlib
import json
from pathlib import Path
import re
import sqlite3
import sys


def json_bytes(value):
    return json.dumps(value, ensure_ascii=False, separators=(',', ':')).encode()


def digest(data):
    return hashlib.sha256(data).hexdigest()


def readonly(path):
    return sqlite3.connect(path.resolve().as_uri() + '?mode=ro&immutable=1', uri=True)


def objects(db, catalog, adapter):
    with readonly(catalog / 'reader.sqlite') as source:
        count = 0
        for path, size, expected in source.execute('SELECT path,size,sha256 FROM pages'):
            if not re.fullmatch(r'/api/(catalog\.json|(catalog|passages)/[a-f0-9]{32}\.json)', path):
                raise ValueError(f'unexpected snapshot route {path}')
            payload = (catalog / 'site' / (path[1:] + '.gz')).read_bytes()
            raw = gzip.decompress(payload)
            if len(raw) != size or digest(raw) != expected:
                raise ValueError(f'catalog object differs from manifest {path}')
            db.execute('INSERT INTO objects VALUES(?,?,?)', (path, size, payload))
            count += 1
    print(f'Checked and packed {count} catalog and passage objects', flush=True)
    catalog_js = (adapter / 'library-data.js').read_bytes()
    db.execute('INSERT INTO objects VALUES(?,?,?)', ('/library-data.js', len(catalog_js), gzip.compress(catalog_js, compresslevel=3, mtime=0)))
    for file in sorted((adapter / 'font-data').glob('*.json')):
        raw = file.read_bytes()
        if not re.fullmatch(r'[a-f0-9]{64}\.json', file.name):
            raise ValueError(f'invalid compiled chapter handle {file.name}')
        db.execute('INSERT INTO objects VALUES(?,?,?)', ('/static/js/font-cantillation-data/' + file.name, len(raw), gzip.compress(raw, compresslevel=3, mtime=0)))


def source_editions(db, legacy):
    # Apply the same markup sanitizer used by the existing read API during import.
    sys.path.insert(0, str(legacy / 'native' / 'adapter'))
    from text_markup import clean

    def clean_chapter(value):
        if isinstance(value, dict):
            return {key: clean_chapter(child) for key, child in value.items()}
        return clean(value)

    with readonly(legacy / 'corpus.sqlite') as source:
        indexes = source.execute("SELECT title,document FROM records WHERE kind='index' AND title IS NOT NULL")
        for title, document in indexes:
            index = json.loads(document)[1]
            db.execute('INSERT INTO book_index VALUES(?,?)', (title, json_bytes(index)))
            db.execute('INSERT OR REPLACE INTO alias VALUES(?,?)', (title.lower(), title))
            for entry in index.get('schema', {}).get('titles', []):
                if isinstance(entry.get('text'), str):
                    db.execute('INSERT OR IGNORE INTO alias VALUES(?,?)', (entry['text'].lower(), title))
        editions = source.execute("SELECT title,document FROM records WHERE kind='texts' AND title IS NOT NULL ORDER BY title,rowid")
        count = 0
        for title, document in editions:
            edition = json.loads(document)[1]
            fields = {key: edition[key] for key in ('versionTitle', 'language', 'actualLanguage', 'license') if edition.get(key) is not None}
            chapter = json_bytes(clean_chapter(edition['chapter']))
            db.execute('INSERT INTO edition(title,fields,chapter) VALUES(?,?,?)', (title, json_bytes(fields), gzip.compress(chapter, compresslevel=3, mtime=0)))
            count += 1
        links = source.execute("SELECT rowid,document FROM records WHERE kind='links' ORDER BY rowid")
        for row, document in links:
            link = json.loads(document)[1]
            refs = link.get('refs', [])
            if len(refs) != 2 or not all(isinstance(ref, str) for ref in refs):
                continue
            db.executemany('INSERT INTO link VALUES(?,?,?,?)', ((ref, row, refs[1-i], link.get('type') or '') for i, ref in enumerate(refs) if i == 0 or ref != refs[0]))
    print(f'Packed {count} editions with indexes and linked references', flush=True)


def word_proofs(db, source):
    sys.path.insert(0, str(source / 'deploy'))
    # Reuse the exact manifest pins and source order of the existing word-proof API.
    import paired_layout_bridge as proof

    layers = [(proof.ROOT, proof.INDEX_SHA256, proof.RELEASE),
              (proof.SUPPLEMENT_ROOT, proof.SUPPLEMENT_SHA256, proof.SUPPLEMENT)]
    for rank, (path, expected, release) in enumerate(layers):
        for key, group in proof.index(path, expected, release)['groups'].items():
            fields = {name: group[name] for name in ('book', 'edition', 'license', 'source', 'source_version_id', 'source_document_SHA256', 'source_index_SHA256')}
            if digest(json_bytes([fields['book'], fields['edition']])) != key:
                raise ValueError('word proof group identity differs')
            db.execute('INSERT INTO proof_group VALUES(?,?,?,?,?)', (key, rank, release, group['prefix'], json_bytes(fields)))
            for prefix, meta in group['buckets'].items():
                payload = (path / key / (prefix + '.json.gz')).read_bytes()
                if len(gzip.decompress(payload)) != meta['bytes'] or digest(payload) != meta['SHA256']:
                    raise ValueError('word proof bucket differs from manifest')
                db.execute('INSERT INTO proof_bucket VALUES(?,?,?,?)', (key, rank, prefix, payload))
    print('Verified both word-proof manifests and their buckets', flush=True)


def native_metadata(db, source):
    sys.path.insert(0, str(source / 'deploy'))
    from native_passage_bridge import NativePassageBridge
    bridge = NativePassageBridge(source / 'private/native-source-metadata-maccabees-native-browser-qualification-20261209T084705Z-r1/catalog.json',
                                 '5107a08032ae4c8ee3343b18b1cd35eb8056721104c8ef92f29b251351215339')
    for ref, descriptor in bridge.chapters.items():
        raw, body = bridge.chapter(descriptor)
        provider = bridge.providers[descriptor['provider_key']]
        if body.get('provider_key') != provider['key'] or body.get('sectionRef') != ref:
            raise ValueError('native metadata identity differs')
        db.execute('INSERT INTO native_metadata VALUES(?,?,?,?)', (ref, descriptor['SHA256'], json_bytes(provider), raw))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('catalog', type=Path)
    parser.add_argument('legacy', type=Path)
    parser.add_argument('reader_source', type=Path)
    parser.add_argument('database', type=Path)
    args = parser.parse_args()
    args.database.touch(mode=0o600, exist_ok=False)
    with sqlite3.connect(args.database) as db:
        db.executescript('''
        PRAGMA journal_mode=OFF;
        PRAGMA synchronous=OFF;
        PRAGMA temp_store=MEMORY;
        PRAGMA user_version=1;
        CREATE TABLE objects(path TEXT PRIMARY KEY, bytes INTEGER NOT NULL, gzip BLOB NOT NULL);
        CREATE TABLE book_index(title TEXT PRIMARY KEY, fields BLOB NOT NULL) WITHOUT ROWID;
        CREATE TABLE alias(name TEXT PRIMARY KEY, title TEXT NOT NULL) WITHOUT ROWID;
        CREATE TABLE edition(id INTEGER PRIMARY KEY, title TEXT NOT NULL, fields BLOB NOT NULL, chapter BLOB NOT NULL);
        CREATE TABLE link(anchor TEXT NOT NULL, row INTEGER NOT NULL, other TEXT NOT NULL, kind TEXT NOT NULL);
        CREATE TABLE proof_group(key TEXT NOT NULL, rank INTEGER NOT NULL, release TEXT NOT NULL, prefix INTEGER NOT NULL, fields BLOB NOT NULL, PRIMARY KEY(key,rank)) WITHOUT ROWID;
        CREATE TABLE proof_bucket(key TEXT NOT NULL, rank INTEGER NOT NULL, prefix TEXT NOT NULL, gzip BLOB NOT NULL, PRIMARY KEY(key,rank,prefix));
        CREATE TABLE native_metadata(ref TEXT PRIMARY KEY, sha256 TEXT NOT NULL, provider BLOB NOT NULL, payload TEXT NOT NULL);
        ''')
        with db:
            objects(db, args.catalog, args.legacy / 'native' / 'adapter')
            source_editions(db, args.legacy)
            word_proofs(db, args.reader_source)
            native_metadata(db, args.reader_source)
            db.execute('CREATE INDEX edition_title ON edition(title,id)')
            db.execute('CREATE INDEX link_anchor ON link(anchor,row)')
            db.execute("ANALYZE")
        db.execute('VACUUM')
        if db.execute('PRAGMA quick_check').fetchall() != [('ok',)]:
            raise ValueError('snapshot integrity check failed')
    print(f'Snapshot ready ({args.database.stat().st_size} bytes)', flush=True)


if __name__ == '__main__':
    main()
