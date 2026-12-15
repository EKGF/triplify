"""Check Triplify's navigation in the generated GraphArch website."""

from html.parser import HTMLParser
from pathlib import Path
import sys


class Navigation(HTMLParser):
    def __init__(self, path):
        super().__init__()
        self.sections = {}
        self.current = {}
        self.active = None
        self.feed(path.read_text())

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "nav":
            self.active = attrs.get("class", "")
            self.sections[self.active] = []
        elif tag == "a" and self.active is not None and "href" in attrs:
            self.sections[self.active].append(attrs["href"])
            current = attrs.get("aria-current")
            if current or "active-section" in attrs.get("class", "").split():
                self.current.setdefault(self.active, []).append((attrs["href"], current))

    def handle_endtag(self, tag):
        if tag == "nav":
            self.active = None


def verify(site):
    canonical = "https://ekgf.org/triplify/"
    assert f'rel="canonical" href="{canonical}"' in (site / "index.html").read_text()
    assert f"<loc>{canonical}</loc>" in (site / "sitemap.xml").read_text()

    for route in ("index.html", "install/index.html", "usage/index.html"):
        navigation = Navigation(site / route)
        sections = navigation.sections
        current = navigation.current.get("primary-navigation", [])
        if route == "index.html":
            assert not current, f"Homepage belongs outside the Documentation chapter: {current}"
        else:
            expected = "page" if route == "install/index.html" else "location"
            assert current == [("../install/", expected)], f"{route}: {current}"
        assert "umbrella-links" in sections, route
        assert any(link.endswith("install/") for link in sections["primary-navigation"]), (
            f"{route}: Documentation should open Install"
        )
        assert "project-navigation" not in sections, f"{route}: extra project navigation row"
        assert not sections.get("project-links"), f"{route}: duplicate project header links"

    homepage = (site / "index.html").read_text()
    assert 'class="project-layout"' in homepage, "Project landing frame is missing"
    assert "project-hero" in homepage, "Project landing hero is missing"

    guide = Navigation(site / "usage/index.html").sections
    links = guide["sidebar-navigation"]
    for page in ("install", "usage", "output-model", "why", "performance", "planned", "contributing"):
        assert any(link.endswith(f"{page}/") for link in links), f"Missing Documentation link: {page}"


if __name__ == "__main__":
    verify(Path(sys.argv[1]))
