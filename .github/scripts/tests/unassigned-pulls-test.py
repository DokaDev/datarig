#!/usr/bin/env python3
"""Tests of .github/scripts/unassigned-pulls.py and pr_text.py, against a GitHub made up here:
python3 .github/scripts/tests/unassigned-pulls-test.py"""

import importlib.util
import sys
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(SCRIPTS))
sys.dont_write_bytecode = True

import pr_text  # noqa: E402

spec = importlib.util.spec_from_file_location("unassigned", SCRIPTS / "unassigned-pulls.py")
unassigned = importlib.util.module_from_spec(spec)
spec.loader.exec_module(unassigned)

SINCE = unassigned.at("2027-01-01T00:00:00Z")


class FakeGitHub:
    """Keeps one state, writes down every change, and answers as the API does."""

    repo = "DokaDev/datarig"

    def __init__(self):
        self.pulls, self.issues, self.writers = {}, {5: [], 6: []}, {"owner"}
        self.changes, self.reopened, self.refuses, self.on_close = [], {}, False, None

    def add(self, number, body, author="ann", **more):
        self.pulls[number] = {
            "number": number, "body": body, "state": "open", "merged": False, "labels": [],
            "created_at": "2027-01-05T10:00:00Z", "user": {"login": author, "type": "User"},
        } | more

    def pull(self, number):
        return dict(self.pulls[number], labels=list(self.pulls[number]["labels"]))

    def assignees(self, number):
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
        self.changes.append("no label")
        self.pulls[number]["labels"] = []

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
        self.assertEqual(self.on_pull("opened"), ["label", said, "closed"])
        self.assertTrue(said.startswith("@ann Thank you for the pull request. I close"))
        self.assertEqual(self.on_pull("edited"), [], "an edit that changes nothing says nothing")

    def test_no_issue_is_told_so(self):
        for body in (None, "", "Adds a thing", "<!-- Part of #5 -->", "```\nPart of #5\n```"):
            self.hub.add(1, body)
            said = unassigned.NO_ISSUE.format(login="ann")
            self.assertEqual(self.on_pull("opened"), ["label", said, "closed"], body)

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
        self.assertEqual(self.on_pull("opened")[-3:], ["closed", "open", "no label"])


class Opening(Case):
    def test_assigning_opens_those_of_the_person(self):
        self.closed()
        self.hub.add(2, "Part of #5", "bob", state="closed", labels=[{"name": unassigned.LABEL}])
        self.hub.add(3, "Part of #6", state="closed", labels=[{"name": unassigned.LABEL}])
        self.assertEqual(self.assign("ann"), ["open", "no label"])
        self.assertEqual([p["state"] for p in self.hub.pulls.values()], ["open", "closed", "closed"])

    def test_an_edit_opens_it(self):
        self.closed("Adds a thing")
        self.hub.issues[5] = ["ann"]
        self.hub.pulls[1]["body"] = "Part of #5"
        self.assertEqual(self.on_pull("edited"), ["open", "no label"])
        self.closed("no issue: typo")
        self.assertEqual(self.on_pull("edited"), ["open", "no label"])

    def test_without_the_label_or_merged_it_never_opens(self):
        self.hub.issues[5] = ["ann"]
        for more in ({"labels": []}, {"merged": True}):
            self.closed()
            self.hub.pulls[1] |= more
            self.assertEqual(self.on_pull("edited") + self.assign("ann") + self.by_hand(), [], more)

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
        self.assertEqual(self.on_pull("edited"), ["no label"])


class Switch(Case):
    def test_off_changes_nothing_and_says_what_would_be(self):
        self.hub.add(1, "")
        self.assertEqual(self.on_pull("opened", since=None), [])
        self.assertIn("#1 would be closed: names no issue", self.log)
        self.closed()
        self.assertEqual(self.assign("ann", since=None), [])
        self.assertIn("#1 would open again", self.log)

    def test_what_is_a_time(self):
        for text in (None, "", "off", "true", "1"):
            self.assertIsNone(unassigned.at(text), text)
        self.assertEqual(unassigned.at(" 2027-01-01T00:00:00Z\n"), SINCE)
        self.assertEqual(unassigned.at("2027-01-01"), SINCE)

    def test_force_is_for_our_own_only(self):
        self.hub.add(1, "", "owner", created_at="2026-01-01T00:00:00Z")
        self.assertEqual(self.by_hand(since=None), [])
        self.assertEqual(self.by_hand(force=True, since=None)[-1], "closed")
        self.hub.pulls[1]["body"] = "no issue: trial"
        self.assertEqual(self.by_hand(force=True, since=None), ["open", "no label"])
        self.hub.add(2, "")
        with self.assertRaises(SystemExit):
            self.by_hand(2, force=True)
        self.assertEqual(self.hub.changes, [])


class Reading(unittest.TestCase):
    def test_issues_of(self):
        text = "#1, a/b#2, DokaDev/datarig#3, https://github.com/DokaDev/datarig/issues/4, &#5; x#6 #1"
        self.assertEqual(pr_text.issues_of(text, "DokaDev/datarig"), [1, 3, 4])

    def test_a_hidden_line_is_no_reason(self):
        for body in ("<!--\nno issue: x\n-->", "~~~\r\nno issue: x\r\n~~~", "no issue:", "has no issue: x"):
            self.assertFalse(pr_text.says_no_issue(pr_text.visible(body)), body)
        self.assertTrue(pr_text.says_no_issue(pr_text.visible("a\r\nNo issue: typo")))


if __name__ == "__main__":
    unittest.main()
