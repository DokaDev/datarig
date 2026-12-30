"""How the description of a pull request is read: one reading for the PR rule (pr-rule.py) and
for closing pull requests without an assignment (unassigned-pulls.py)."""

import re
import string

# Anybody can write a description, of up to 65,536 characters: every pattern here takes time in
# proportion to its length. Hence the longest names that GitHub has (39 and 100 characters).
REPO = r"[\w.-]{1,39}/[\w.-]{1,100}"
REF = rf"(?:(?<![\w&/])(?:{REPO})?#\d+\b|https://github\.com/{REPO}/issues/\d+\b)"


def visible(body):
    """The description without what does not count: the template's guidance (HTML comments) and
    fenced code blocks."""
    # A description edited on the web has CRLF line endings.
    body = (body or "").replace("\r\n", "\n").replace("\r", "\n")
    # A comment that never ends hides nothing. Set aside, as each would be searched to the end.
    end = body.rfind("-->") + 3
    if end >= 3:
        body = body[:end] + body[end:].replace("<!--", "\0")
    else:
        body = body.replace("<!--", "\0")
    # One pass, so that whichever starts first hides the other inside it. A fenced block ends
    # at a line of the same fence character, at least as long. Anything else counts: when
    # in doubt the rule passes, as a maintainer reads every description anyway.
    return re.sub(
        r"^ {0,3}(?P<f>(?P<c>[`~])(?P=c){2,}).*?(?:^ {0,3}(?P=f)(?P=c)*[ \t]*$|\Z)"
        r"|<!--.*?-->",
        "",
        body,
        flags=re.S | re.M,
    ).replace("\0", "<!--")


def names_issue(text):
    """Whether a visible text names an issue, of any repository."""
    return re.search(REF, text) is not None


def reasons(text):
    """What a visible text says in its lines `no issue: <reason>`."""
    return re.findall(r"^[^\S\n]*no issue:[ \t]*(\S.*)", text, flags=re.I | re.M)


def says_no_issue(text):
    """Whether a visible text has the line `no issue: <reason>`."""
    return bool(reasons(text))


def is_release(reason):
    """Whether a reason says that this is a release and nothing else: `release`, `Release.`,
    `release 0.68.0`. With other words it may well be about one (`release badge is broken`), and
    counts as any reason."""
    words = reason.strip(string.punctuation + string.whitespace)
    return re.fullmatch(r"release(?:[\W_]*v?\d[\w.+-]*)?", words, flags=re.I) is not None


def issues_of(text, repo, most):
    """The numbers of the first `most` issues of `repo` (`owner/name`) that a visible text names."""
    numbers = []
    for ref in re.findall(REF, text):
        named, number = re.fullmatch(
            r"(?:https://github\.com/)?(.*?)(?:#|/issues/)(\d+)", ref
        ).groups()
        # No issue has a number of ten digits, and int() refuses one of thousands.
        if named.lower() not in ("", repo.lower()) or len(number) > 9 or int(number) in numbers:
            continue
        numbers.append(int(number))
        if len(numbers) == most:
            break
    return numbers
