#!/usr/bin/env python3
"""Tests of .github/scripts/unassigned-pulls.py and pr_text.py, against a GitHub made up here:
python3 .github/scripts/tests/unassigned-pulls-test.py"""

import importlib.util
import sys
import time
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(SCRIPTS))
sys.dont_write_bytecode = True

import pr_text  # noqa: E402

spec = importlib.util.spec_from_file_location("unassigned", SCRIPTS / "unassigned-pulls.py")
unassigned = importlib.util.module_from_spec(spec)
spec.loader.exec_module(unassigned)

spec = importlib.util.spec_from_file_location("pr_rule", SCRIPTS / "pr-rule.py")
rule = importlib.util.module_from_spec(spec)
spec.loader.exec_module(rule)

SINCE = unassigned.at("2027-01-01T00:00:00Z")


ASSIGNED = (
    "@ann You are assigned to the issue now, so this pull request is open again. The checks start once I "
    "approve them, and then I review it. There is nothing more you need to do for now."
)
SMALL_FIX = ASSIGNED.replace(
    "You are assigned to the issue now", "The description now says why this small fix needs no issue"
)


class FakeGitHub:
    """Keeps one state, writes down every change, and answers as the API does."""

    repo = "DokaDev/datarig"

    def __init__(self):
        self.pulls, self.issues, self.writers = {}, {5: [], 6: []}, {"owner"}
        self.changes, self.reopened, self.refuses, self.on_close = [], {}, False, None
        self.people_closed, self.looked_up = set(), 0

    def add(self, number, body, author="ann", **more):
        self.pulls[number] = {
            "number": number, "body": body, "state": "open", "merged": False, "labels": [],
            "created_at": "2027-01-05T10:00:00Z", "user": {"login": author, "type": "User"},
        } | more

    def pull(self, number):
        return dict(self.pulls[number], labels=list(self.pulls[number]["labels"]))

    def closed_by_bot(self, number):
        return number not in self.people_closed

    def assignees(self, number):
        self.looked_up += 1
        return self.issues.get(number)

    def may_write(self, login):
        return login in self.writers

    def reopened_by(self, number):
        return self.reopened.get(number, [])

    def closed_with_label(self, login):
        return [n for n, p in self.pulls.items()
                if p["state"] == "closed" and p["user"]["login"] == login and p["labels"]]

    def set_state(self, number, state):
        if state == "open" and self.refuses:
            raise unassigned.Refused("no")
        self.changes.append(state)
        self.pulls[number]["state"] = state
        if state == "closed" and self.on_close:
            self.on_close()

    def add_label(self, number):
        self.changes.append("label")
        self.pulls[number]["labels"] = [{"name": unassigned.LABEL}]

    def remove_label(self, number):
        there, self.pulls[number]["labels"] = bool(self.pulls[number]["labels"]), []
        if there:
            self.changes.append("no label")
        return there

    def comment(self, number, text):
        self.changes.append(text)


class Case(unittest.TestCase):
    def setUp(self):
        self.hub, self.log = FakeGitHub(), []

    def event(self, name, since=SINCE, **event):
        rule = unassigned.Rule(self.hub, since, self.log.append, lambda: None)
        self.hub.changes = []
        unassigned.run(rule, name, event)
        return self.hub.changes

    def on_pull(self, action, number=1, **more):
        return self.event("pull_request_target", action=action, pull_request={"number": number}, **more)

    def assign(self, login, issue=5, **more):
        self.hub.issues[issue].append(login)
        return self.event("issues", assignee={"login": login}, **more)

    def by_hand(self, number=1, force=False, **more):
        return self.event("workflow_dispatch", inputs={"pull": str(number), "force": force}, **more)

    def closed(self, body="Part of #5", **more):
        self.hub.add(1, body, state="closed", labels=[{"name": unassigned.LABEL}], **more)


class Closing(Case):
    def test_not_assigned_is_labelled_told_and_closed_once(self):
        self.hub.add(1, "Part of #5")
        said = unassigned.NOT_ASSIGNED.format(login="ann")
        self.assertEqual(self.on_pull("opened"), ["label", "closed", said])
        self.assertTrue(said.startswith("@ann Thank you for the pull request. I close"))
        self.assertEqual(self.on_pull("edited"), [], "an edit that changes nothing says nothing")

    def test_no_issue_is_told_so(self):
        for body in (None, "", "Adds a thing", "<!-- Part of #5 -->", "```\nPart of #5\n```"):
            self.hub.add(1, body)
            said = unassigned.NO_ISSUE.format(login="ann")
            self.assertEqual(self.on_pull("opened"), ["label", "closed", said], body)

    def test_what_passes_stays_open(self):
        self.hub.issues[6] = ["Bob", "Ann"]
        for body in ("Part of #6", "Part of #5 and #6", "Part of dokadev/DataRig#6",
                     "https://github.com/DokaDev/datarig/issues/6", "no issue: typo"):
            self.hub.add(1, body)
            self.assertEqual(self.on_pull("opened"), [], body)

    def test_only_issues_of_this_repository_count(self):
        self.hub.issues[6] = ["ann"]
        for body in ("Part of other/repo#6", "https://github.com/other/datarig/issues/6", "Part of #99"):
            self.hub.add(1, body)
            self.assertIn("closed", self.on_pull("opened"), body)

    def test_a_release_comes_from_a_maintainer(self):
        said = unassigned.NO_ISSUE.format(login="ann")
        for reason in ("release", "Release", "RELEASE.", "release 0.68.0", "release: 0.68.0", "**release**",
                       "_release_", "`release v0.68.0-rc.1`", "release \t", "release (0.68.0)!"):
            self.hub = FakeGitHub()
            self.hub.add(1, f"no issue: {reason}")
            self.assertEqual(self.on_pull("opened"), ["label", "closed", said], reason)
            self.assertEqual(self.on_pull("edited"), [], "the same reason opens nothing")
            # Of a maintainer it counts, also where nothing else exempts (force).
            self.hub.add(2, f"no issue: {reason}", "owner")
            self.assertEqual(self.on_pull("opened", 2) + self.by_hand(2, force=True), [], reason)

    def test_a_reason_about_a_release_is_none_of_a_release(self):
        for reason in ("typo in the release notes", "release notes typo", "release-note link", "released twice", "release tooling",
                       "release badge is broken in the README", "release date is wrong", "release.yml comment",
                       "release CI fix", "release: typo in docs", "release/README typo", "release 0.68.0 link typo"):
            self.hub.add(1, f"no issue: {reason}")
            self.assertEqual(self.on_pull("opened"), [], reason)

    def test_who_is_exempt(self):
        for more in ({"author": "owner"}, {"user": {"login": "dep[bot]", "type": "Bot"}},
                     {"created_at": "2026-12-31T23:59:59Z"}):
            self.hub.add(1, "", **more)
            for action in ("opened", "reopened"):
                self.assertEqual(self.on_pull(action), [], more)

    def test_opened_again_by_a_maintainer_it_stays_open(self):
        self.closed()
        self.hub.pulls[1]["state"] = "open"
        self.hub.reopened[1] = [{"login": "owner", "type": "User"}]
        self.assertEqual(self.on_pull("reopened"), ["no label"])
        self.assertEqual(self.on_pull("reopened"), [])

    def test_opened_again_by_its_author_or_a_bot_it_is_judged(self):
        self.hub.writers.add("github-actions[bot]")
        for actor in ({"login": "ann", "type": "User"}, {"login": "github-actions[bot]", "type": "Bot"}):
            self.hub.add(1, "Part of #5")
            self.hub.reopened[1] = [actor]
            self.assertIn("closed", self.on_pull("reopened"))

    def test_an_edit_closes_no_open_pull_request(self):
        self.hub.add(1, "")
        self.assertEqual(self.on_pull("edited"), [])

    def test_assigned_while_it_was_being_closed(self):
        self.hub.add(1, "Part of #5")
        self.hub.on_close = lambda: self.hub.issues[5].append("ann")
        said = unassigned.NOT_ASSIGNED.format(login="ann")
        self.assertEqual(self.on_pull("opened"), ["label", "closed", said, "open", "no label", ASSIGNED])

    def test_only_the_first_issues_are_looked_up(self):
        self.hub.add(1, " ".join(f"#{n}" for n in range(100, 11000)))
        self.assertIn("closed", self.on_pull("opened"))
        self.assertEqual(self.hub.looked_up, 2 * unassigned.ISSUES, "before closing and after")
        # The same one many times counts once.
        self.hub.issues[6] = ["ann"]
        self.hub.add(1, "#5 " * 500 + "#6")
        self.assertEqual(self.on_pull("opened"), [])

    def test_a_number_that_none_has(self):
        self.hub.add(1, "Part of #" + "1" * 5000)
        self.assertIn("closed", self.on_pull("opened"))

    def test_what_fails_half_way_is_put_back(self):
        for step in ("add_label", "set_state", "comment"):
            self.hub = FakeGitHub()
            self.hub.add(1, "")
            before, real = self.hub.pull(1), getattr(self.hub, step)

            def fails(number, value=None, real=real):
                if value == "open":
                    return real(number, value)
                raise RuntimeError("403")

            setattr(self.hub, step, fails)
            with self.assertRaises(RuntimeError):
                self.on_pull("opened")
            self.assertEqual(self.hub.pull(1), before, step)

    def test_what_cannot_be_put_back_can_still_open_later(self):
        self.hub.add(1, "")
        real = self.hub.set_state

        def set_state(number, state):
            if state == "open":
                raise RuntimeError("500")
            real(number, state)

        def comment(number, text):
            raise RuntimeError("403")

        self.hub.set_state, self.hub.comment = set_state, comment
        with self.assertRaises(RuntimeError):
            self.on_pull("opened")
        pull = self.hub.pull(1)
        self.assertEqual((pull["state"], bool(pull["labels"])), ("closed", True))

    def test_odd_descriptions_are_judged_or_left(self):
        odd = [None, "\0", "\ud800 #5", "#", "#0", "#00005", "#" + "9" * 65535, "#\u0665", "Part of #5\u202e",
               "{login} {0} %s", "<!--" * 16384, "```" * 21845, "@everyone ::error::x", "\r" * 65536,
               "https://github.com/" * 3449, "DokaDev/datarig#" * 4096, "\U0001f600" * 16384]
        for body in odd:
            for action in ("opened", "edited"):
                self.hub = FakeGitHub()
                self.hub.add(1, body)
                self.on_pull(action)
                pull = self.hub.pull(1)
                self.assertEqual(pull["state"] == "closed", bool(pull["labels"]), repr(body)[:30])
                self.assertLessEqual(self.hub.looked_up, 2 * unassigned.ISSUES)

    def test_an_error_while_judging_changes_nothing(self):
        def broken(number):
            raise ValueError("odd")

        self.hub.assignees = broken
        self.hub.add(1, "Part of #5")
        with self.assertRaises(ValueError):
            self.on_pull("opened")
        self.assertEqual(self.hub.changes, [])


class Opening(Case):
    def test_assigning_opens_those_of_the_person(self):
        self.closed()
        self.hub.add(2, "Part of #5", "bob", state="closed", labels=[{"name": unassigned.LABEL}])
        self.hub.add(3, "Part of #6", state="closed", labels=[{"name": unassigned.LABEL}])
        self.assertEqual(self.assign("ann"), ["open", "no label", ASSIGNED])
        self.assertEqual([p["state"] for p in self.hub.pulls.values()], ["open", "closed", "closed"])

    def test_one_that_fails_does_not_hold_up_the_others(self):
        self.closed()
        self.hub.add(2, "Part of #5", state="closed", labels=[{"name": unassigned.LABEL}])
        real = self.hub.closed_by_bot
        self.hub.closed_by_bot = lambda number: real(number) if number == 2 else 1 / 0
        with self.assertRaises(SystemExit):
            self.assign("ann")
        self.assertEqual([p["state"] for p in self.hub.pulls.values()], ["closed", "open"])

    def test_an_edit_opens_it(self):
        self.closed("Adds a thing")
        self.hub.issues[5] = ["ann"]
        self.hub.pulls[1]["body"] = "Part of #5"
        self.assertEqual(self.on_pull("edited"), ["open", "no label", ASSIGNED])
        self.closed("no issue: typo")
        self.assertEqual(self.on_pull("edited"), ["open", "no label", SMALL_FIX])
        self.assertEqual(self.on_pull("edited"), [], "said once")

    def test_it_stays_open_when_the_comment_fails(self):
        self.closed("no issue: typo")

        def comment(number, text):
            raise RuntimeError("403")

        self.hub.comment = comment
        with self.assertRaises(RuntimeError):
            self.on_pull("edited")
        self.assertEqual((self.hub.pulls[1]["state"], self.hub.pulls[1]["labels"]), ("open", []))

    def test_of_two_runs_that_open_it_one_says_so(self):
        self.closed("no issue: typo")
        real = self.hub.set_state

        def set_state(number, state):
            real(number, state)
            # The other run was quicker with the label.
            self.hub.pulls[number]["labels"] = []

        self.hub.set_state = set_state
        self.assertEqual(self.on_pull("edited"), ["open"])

    def test_a_release_from_outside_opens_as_any_other(self):
        self.closed("no issue: release\nno issue: typo")
        self.assertEqual(self.on_pull("edited"), ["open", "no label", SMALL_FIX])
        self.closed("no issue: release\nPart of #5")
        self.assertEqual(self.on_pull("edited"), [])
        self.assertEqual(self.assign("ann"), ["open", "no label", ASSIGNED])

    def test_without_the_label_or_merged_it_never_opens(self):
        self.hub.issues[5] = ["ann"]
        for more in ({"labels": []}, {"merged": True}):
            self.closed()
            self.hub.pulls[1] |= more
            self.assertEqual(self.on_pull("edited") + self.assign("ann") + self.by_hand(), [], more)

    def test_what_a_person_closed_stays_closed(self):
        self.closed("no issue: typo")
        self.hub.people_closed = {1}
        self.assertEqual(self.on_pull("edited") + self.assign("ann") + self.by_hand(), [])

    def test_a_refusal_is_told_once(self):
        self.closed()
        self.hub.refuses = True
        said = unassigned.CANNOT_REOPEN.format(login="ann")
        self.assertEqual(self.assign("ann"), ["no label", said])
        self.assertEqual(self.on_pull("edited"), [])

    def test_opened_by_another_run_is_no_refusal(self):
        self.closed("no issue: typo")

        def set_state(number, state):
            self.hub.pulls[number]["state"] = "open"
            raise unassigned.Refused("it is open")

        self.hub.set_state = set_state
        self.assertEqual(self.on_pull("edited"), ["no label", SMALL_FIX])


class Switch(Case):
    def test_off_changes_nothing_and_says_what_would_be(self):
        self.hub.add(1, "")
        self.assertEqual(self.by_hand(since=None), [])
        self.assertIn("#1 would be closed: names no issue", self.log)
        self.closed("no issue: typo")
        self.assertEqual(self.by_hand(since=None), [])
        self.assertIn("#1 would open again", self.log)

    def test_off_an_event_asks_github_nothing(self):
        self.hub = None

        class Nothing:
            def __getattr__(self, name):
                raise AssertionError(f"asked for {name}")

        for name, event in (
            ("pull_request_target", {"action": "opened", "pull_request": {"number": 1}}),
            ("pull_request_target", {"action": "edited", "pull_request": {"number": 1}}),
            ("issues", {"assignee": {"login": "ann"}}),
        ):
            unassigned.run(unassigned.Rule(Nothing(), None, self.log.append), name, event)
        self.assertEqual(self.log, ["Switched off: nothing is looked at"] * 3)

    def test_what_is_a_time(self):
        for text in (None, "", "off", "true", "1"):
            self.assertIsNone(unassigned.at(text), text)
        self.assertEqual(unassigned.at(" 2027-01-01T00:00:00Z\n"), SINCE)
        self.assertEqual(unassigned.at("2027-01-01"), SINCE)

    def test_force_is_for_our_own_only(self):
        self.hub.add(1, "", "owner", created_at="2026-01-01T00:00:00Z")
        self.assertEqual(self.by_hand(since=None), [])
        self.assertIn("closed", self.by_hand(force=True, since=None))
        self.hub.pulls[1]["body"] = "no issue: trial"
        self.assertEqual(self.by_hand(force=True, since=None), ["open", "no label", SMALL_FIX.replace("ann", "owner")])
        self.hub.add(2, "")
        with self.assertRaises(SystemExit):
            self.by_hand(2, force=True)
        self.assertEqual(self.hub.changes, [])


class Reading(unittest.TestCase):
    def test_issues_of(self):
        text = "#1, a/b#2, DokaDev/datarig#3, https://github.com/DokaDev/datarig/issues/4, &#5; x#6 #1"
        self.assertEqual(pr_text.issues_of(text, "DokaDev/datarig", 10), [1, 3, 4])
        self.assertEqual(pr_text.issues_of(text, "DokaDev/datarig", 2), [1, 3])

    def test_a_comment_that_never_ends_hides_nothing(self):
        for body in ("<!-- a #1", "<!-- x --> <!-- a #1", "<!-->#1"):
            self.assertIn("#1", pr_text.visible(body))
        self.assertEqual(pr_text.visible("a<!-- <!-- #1 -->b"), "ab")

    def test_no_description_takes_long(self):
        size = 65536
        shapes = ["\n", " ", "-", ".", "a", "`", "~", "<!--", "-->", "#", "/", "a/", "-/", "`\n", "```\n",
                  "fix ", "https://github.com/", "no issue:", "no issue: \n", "<!-- -->", "\t\n"]
        bodies = [s * (size // len(s)) for s in shapes]
        bodies += ["no issue: " + s for s in ("release" + "." * size + "x", "release 1" + "." * size + "x",
                                              "." * size + "x", "release " + "_" * size)]
        bodies += ["-" * (size // 2) + "/" + "-" * (size // 2), "fix" + " " * size, "```" + "\n<!--" * 13000]
        for body in bodies:
            start = time.monotonic()
            text = pr_text.visible(body)
            pr_text.names_issue(text), pr_text.issues_of(text, "a/b", 10)
            [pr_text.is_release(reason) for reason in pr_text.reasons(text)]
            rule.closing_keywords(text, [])
            self.assertLess(time.monotonic() - start, 1, repr(body[:20]))

    def test_a_hidden_line_is_no_reason(self):
        for body in ("<!--\nno issue: x\n-->", "~~~\r\nno issue: x\r\n~~~", "no issue:", "has no issue: x"):
            self.assertFalse(pr_text.says_no_issue(pr_text.visible(body)), body)
        self.assertTrue(pr_text.says_no_issue(pr_text.visible("a\r\nNo issue: typo")))


if __name__ == "__main__":
    unittest.main()
