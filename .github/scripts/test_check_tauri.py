import json
import unittest

from check_tauri import BASELINE, check_advisories, check_lock


class TauriChecks(unittest.TestCase):
    def test_patch_floor_for_all_locked_copies(self):
        def lock(*versions):
            return {"package": [{"name": "tauri", "version": version} for version in versions]}

        check_lock(lock("2.11.6", "2.12.0"))
        for versions in [(), ("2.11.5", "2.11.6"), ("2.11.6-rc.1",), ("3.0.0",)]:
            with self.subTest(versions=versions), self.assertRaises(ValueError):
                check_lock(lock(*versions))

    def test_vendor_changes_require_review(self):
        def record(key, timestamp):
            return {"ghsa_id": key, "updated_at": timestamp, "state": "published"}

        base = json.loads(BASELINE.read_bytes())
        self.assertIn("GHSA-w28w-mhc8-qvjv", base)
        records = [record(key, updated) for key, updated in base.items()]
        check_advisories(list(reversed(records)), base)
        extra = record("GHSA-test-test-test", "2030-01-01T00:00:00Z")
        revised = dict(records[0], updated_at=extra["updated_at"])
        for response in [records + [extra], [revised] + records[1:]]:
            with self.assertRaisesRegex(ValueError, "Review https://github.com/tauri-apps"):
                check_advisories(response, base)

        for response in [
            records[1:],
            records + records, [], {}, [extra] * 100,
            [dict(extra, ghsa_id="invalid")], [dict(extra, state="draft")],
        ]:
            with self.assertRaises(ValueError):
                check_advisories(response, base)
