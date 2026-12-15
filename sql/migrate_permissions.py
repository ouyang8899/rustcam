#!/usr/bin/env python3
"""
Apply the permission catalog to the database.

The catalog lives in `sql/permissions.json`, which is exported from the Rust
catalog (`crates/rustcam-media/src/auth/permissions.rs`) by

    cargo run -p rustcam-media --bin permission_catalog -- sql/permissions.json

`crates/rustcam-media/tests/permission_catalog.rs` fails when the JSON and the
Rust catalog disagree, so this script always applies the current Rust catalog.

Idempotent: permissions are upserted by name, grants are only added. Nothing is
ever revoked.

Usage:
    python migrate_permissions.py [--only <object>]
"""

import argparse
import json
import os
import re
import sys
from urllib.parse import urlparse

SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
CONFIG_PATH = os.path.join(SCRIPT_DIR, "..", "config.toml")
CATALOG_PATH = os.path.join(SCRIPT_DIR, "permissions.json")


def parse_config():
    """Read the database URL from config.toml"""
    with open(CONFIG_PATH, "r", encoding="utf-8") as f:
        content = f.read()
    match = re.search(r'url\s*=\s*["\']([^"\']+)["\']', content)
    if not match:
        raise ValueError("Could not find database URL in config.toml")
    return match.group(1)


def get_connection(db_url):
    """Create a database connection (the URL may carry extra query params)"""
    import psycopg2

    parsed = urlparse(db_url)
    return psycopg2.connect(
        host=parsed.hostname or "localhost",
        port=parsed.port or 5432,
        database=parsed.path.lstrip("/") or "rustcam",
        user=parsed.username or "postgres",
        password=parsed.password or "",
    )


def load_catalog():
    with open(CATALOG_PATH, "r", encoding="utf-8") as f:
        document = json.load(f)
    return document["permissions"], document["grants"]


def apply(permissions, grants, only=None):
    points = [p for p in permissions if not only or p["object"] == only]
    if not points:
        raise ValueError("no permission point for object %r" % only)

    names = {p["name"] for p in points}
    selected_grants = [g for g in grants if g["permission"] in names]

    conn = get_connection(parse_config())
    conn.autocommit = True
    cur = conn.cursor()

    for point in points:
        cur.execute(
            "insert into permissions (id, name, description) "
            "values (gen_random_uuid(), %s, %s) "
            "on conflict (name) do update set description = excluded.description",
            (point["name"], point["description"]),
        )
        print("OK   permission", point["name"])

    for grant in selected_grants:
        cur.execute(
            "insert into role_permissions (role_id, permission_id) "
            "select r.id, p.id from roles r join permissions p on p.name = %s "
            "where r.name = %s on conflict do nothing",
            (grant["permission"], grant["role"]),
        )
        print("OK   grant", grant["permission"], "to role", grant["role"])

    cur.execute(
        "select r.name, p.name from role_permissions rp "
        "join roles r on r.id = rp.role_id "
        "join permissions p on p.id = rp.permission_id "
        "where p.name = any(%s) order by r.name, p.name",
        (sorted(names),),
    )
    for row in cur.fetchall():
        print(row)

    conn.close()


def main():
    parser = argparse.ArgumentParser(description="Apply the permission catalog.")
    parser.add_argument(
        "--only",
        help="apply a single permission object, e.g. drone",
    )
    args = parser.parse_args()

    permissions, grants = load_catalog()
    apply(permissions, grants, args.only)
    return 0


if __name__ == "__main__":
    sys.exit(main())
