"""How the description of a pull request is read: one reading for the PR rule (pr-rule.py) and
for closing pull requests without an assignment (unassigned-pulls.py)."""

import re

REF = (
    r"(?:(?<![\w&/])(?:[\w.-]+/[\w.-]+)?#\d+\b"
    r"|https://github\.com/[\w.-]+/[\w.-]+/issues/\d+\b)"
)


def visible(body):
    """The description without what does not count: the template's guidance (HTML comments) and
    fenced code blocks."""
    # A description edited on the web has CRLF line endings.
    body = (body or "").replace("\r\n", "\n").replace("\r", "\n")
    # One pass, so that whichever starts first hides the other inside it. A fenced block ends
    # at a line of the same fence character, at least as long. Anything else counts: when
    # in doubt the rule passes, as a maintainer reads every description anyway.
    return re.sub(
        r"^ {0,3}(?P<f>(?P<c>[`~])(?P=c){2,}).*?(?:^ {0,3}(?P=f)(?P=c)*[ \t]*$|\Z)"
        r"|<!--.*?-->",
        "",
        body,
        flags=re.S | re.M,
    )


def names_issue(text):
    """Whether a visible text names an issue, of any repository."""
    return re.search(REF, text) is not None


def says_no_issue(text):
    """Whether a visible text has the line `no issue: <reason>`."""
    return re.search(r"^\s*no issue:[ \t]*\S", text, flags=re.I | re.M) is not None


def issues_of(text, repo):
    """The numbers of the issues of `repo` (`owner/name`) that a visible text names, in order."""
    numbers = []
    for ref in re.findall(REF, text):
        named, number = re.fullmatch(
            r"(?:https://github\.com/)?(.*?)(?:#|/issues/)(\d+)", ref
        ).groups()
        if named.lower() in ("", repo.lower()) and int(number) not in numbers:
            numbers.append(int(number))
    return numbers
