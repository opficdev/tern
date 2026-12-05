#!/usr/bin/env python3
"""Records the upstream database's schema and migration ledger at UPSTREAM_REF.

    scripts/record-store-baseline.py <base-dir>/userdata/statev2.sqlite

Point it at the database of a scratch upstream server, never at
~/.t3/userdata, that has just started on an empty base folder at the
baseline in UPSTREAM_REF. It opens the file read-only and writes:

- crates/server-store/src/ledger.txt: the ledger the read-only store accepts,
  one `<migration id> <name>` per line.
- crates/server-store/src/baseline/statev2-baseline.sql: the schema in creation
  order, the ledger and the projection metadata, which the store's tests
  build their databases from.

Run it again when the baseline is bumped; the diff shows any schema change.
See docs/server-orchestration.md.
"""

import os
import sqlite3
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LEDGER = os.path.join(ROOT, "crates", "server-store", "src", "ledger.txt")
FIXTURE = os.path.join(ROOT, "crates", "server-store", "src", "baseline", "statev2-baseline.sql")


def quote(value):
    if value is None:
        return "NULL"
    if isinstance(value, int):
        return str(value)
    return "'" + str(value).replace("'", "''") + "'"


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__.strip())
    path = os.path.abspath(sys.argv[1])
    if os.path.realpath(path).startswith(os.path.realpath(os.path.expanduser("~/.t3"))):
        sys.exit("refusing to open the live T3 Code folder; use a scratch base folder")
    with open(os.path.join(ROOT, "UPSTREAM_REF")) as file:
        ref = file.read().strip()

    db = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
    shadow = {row[0] for row in db.execute("SELECT name FROM pragma_table_list WHERE type = 'shadow'")}
    schema = [
        sql
        for name, sql in db.execute("SELECT name, sql FROM sqlite_schema ORDER BY rowid")
        if sql is not None and name not in shadow and not name.startswith("sqlite_")
    ]
    ledger = db.execute("SELECT migration_id, name FROM effect_sql_migrations ORDER BY migration_id").fetchall()
    metadata = db.execute(
        "SELECT projection_name, schema_version, last_sequence, updated_at"
        " FROM orchestration_v2_projection_metadata ORDER BY projection_name"
    ).fetchall()
    db.close()

    with open(LEDGER, "w") as file:
        for migration_id, name in ledger:
            file.write(f"{migration_id} {name}\n")

    with open(FIXTURE, "w") as file:
        file.write(f"-- upstream's statev2.sqlite at {ref}, recorded by scripts/record-store-baseline.py\n\n")
        for sql in schema:
            file.write(f"{sql};\n\n")
        file.write("INSERT INTO effect_sql_migrations (migration_id, name) VALUES\n")
        file.write(",\n".join(f"  ({migration_id}, {quote(name)})" for migration_id, name in ledger))
        file.write(";\n\n")
        for row in metadata:
            values = ", ".join(quote(value) for value in row)
            file.write(
                "INSERT INTO orchestration_v2_projection_metadata"
                f" (projection_name, schema_version, last_sequence, updated_at) VALUES ({values});\n"
            )
    print(f"{len(schema)} schema entries, {len(ledger)} migrations")


if __name__ == "__main__":
    main()
