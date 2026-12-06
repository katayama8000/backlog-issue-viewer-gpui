"""Create a demo SQLite DB with fake issues, using the schema from src/db.rs.

Usage: python3 scripts/seed_demo.py OUT.sqlite3 [COUNT]
"""
import random
import re
import subprocess
import sys
from pathlib import Path

out = Path(sys.argv[1])
count = int(sys.argv[2]) if len(sys.argv) > 2 else 20000
src = (Path(__file__).parent.parent / "src" / "db.rs").read_text()
schema = re.search(r'const SCHEMA: &str = r#"(.*?)"#;', src, re.S).group(1)

random.seed(1)
projects = ["WEB", "API", "MOBILE", "INFRA", "DOCS"]
summaries = [
    "Login page is slow", "Search results are in the wrong order", "Search index rebuild fails",
    "Notification emails are not delivered", "Timeout on file upload", "Dashboard charts render incorrectly",
    "CSV export missing columns", "Review permission settings", "Memory leak in worker",
    "Issue list pagination bug", "Dark mode contrast issues", "Adjust API rate limits",
    "Wiki preview broken", "Gantt chart dates are off by one", "Webhook retry policy",
]
descriptions = [
    "Steps to reproduce: 1. Log in 2. Open the issue list. A timeout occurs.",
    "The full-text index is not updated after bulk import; users see stale results.",
    "Only happens in production. The logs show the database connection pool was exhausted.",
    "Steps: open the dashboard, switch to dark mode, observe low contrast on charts.",
    "Uploading an attachment returns 413. Check nginx client_max_body_size.",
]
statuses = ["Open", "In Progress", "Resolved", "Closed"]
users = ["Alice", "Bob", "Carol", "Dave", ""]
types = ["Bug", "Task", "Request"]


def q(s: str) -> str:
    return "'" + s.replace("'", "''") + "'"


rows = []
for i in range(1, count + 1):
    p = random.choice(projects)
    updated = f"2026-{random.randint(1, 11):02d}-{random.randint(1, 28):02d}T10:00:00Z"
    attachment = "design-spec.pdf" if i % 17 == 0 else ""
    rows.append(
        f"({i},{q(f'{p}-{i}')},{q(p)},{q(random.choice(summaries) + f' ({i})')},"
        f"{q(random.choice(descriptions))},{q(random.choice(types))},{q(random.choice(statuses))},"
        f"'Normal',{q(random.choice(users))},'Alice',{q(updated)},{q(updated)},{q(attachment)})"
    )

out.parent.mkdir(parents=True, exist_ok=True)
for suffix in ("", "-wal", "-shm"):
    Path(str(out) + suffix).unlink(missing_ok=True)
sql = schema + "\nBEGIN;\n"
sql += "".join(
    "INSERT INTO issues VALUES " + ",".join(rows[j:j + 500]) + ";\n"
    for j in range(0, len(rows), 500)
)
sql += "COMMIT;\n"
subprocess.run(["sqlite3", str(out)], input=sql.encode(), check=True)
print(f"wrote {count} issues to {out}")
