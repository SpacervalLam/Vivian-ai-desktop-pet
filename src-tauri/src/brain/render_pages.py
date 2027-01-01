"""Isolated renderer. All filenames are host-generated, relative to a private temp dir."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import zipfile
import xml.etree.ElementTree as XML


def validate_office(source):
    # Do not let automation load macros, embedded programs or linked media.
    with zipfile.ZipFile(source) as archive:
        entries = archive.infolist()
        if len(entries) > 4096 or sum(x.file_size for x in entries) > 128 * 1024**2:
            raise ValueError("archive limits")
        for entry in entries:
            name = entry.filename.lower()
            if any(x in name for x in ("vbaproject", "/activex/", "/embeddings/",
                                        "/externallinks/", "/connections.xml", "/querytables/")):
                raise ValueError("active content")
            if name.endswith(".rels"):
                data = archive.read(entry)
                if b"<!DOCTYPE" in data:
                    raise ValueError("doctype")
                for rel in XML.fromstring(data):
                    target = rel.get("Target", "")
                    external = rel.get("TargetMode", "").lower() == "external"
                    if external or ":" in target or target.startswith(("//", "\\")):
                        if not rel.get("Type", "").endswith("/hyperlink"):
                            raise ValueError("external resource")


def pages(total, limit):
    if not 1 <= START <= total <= 2000:
        raise ValueError("page count")
    return list(range(START, min(START + limit, total + 1)))


def render_pdf(path, limit):
    import pymupdf
    with pymupdf.open(path) as doc:
        indexes = pages(len(doc), limit)
        for i, page_no in enumerate(indexes):
            page = doc[page_no - 1]
            scale = 1440 / max(page.rect.width, page.rect.height)
            pix = page.get_pixmap(matrix=pymupdf.Matrix(scale, scale), alpha=False)
            pix.save(f"page{i}.jpg", jpg_quality=88)
        return len(doc), indexes


def office(source, ext, limit):
    import win32com.client
    names = {"pptx": ("KWPP.Application", "PowerPoint.Application"),
             "docx": ("KWPS.Application", "Word.Application"),
             "xlsx": ("KET.Application", "Excel.Application")}
    for name in names[ext]:
        try:
            app = win32com.client.DispatchEx(name)
            break
        except Exception:
            continue
    else:
        raise RuntimeError("no office")
    doc = None
    security = None
    owned_word = False
    try:
        if ext == "docx":
            owned_word = not app.Visible and app.Documents.Count == 0
        security = app.AutomationSecurity
        app.AutomationSecurity = 3
        if ext == "pptx":
            doc = app.Presentations.Open(str(source), -1, 0, 0)
            total = doc.Slides.Count
            indexes = pages(total, limit)
            w, h = doc.PageSetup.SlideWidth, doc.PageSetup.SlideHeight
            scale = 1440 / max(w, h)
            for i, page_no in enumerate(indexes):
                doc.Slides.Item(page_no).Export(str(Path(f"page{i}.jpg").resolve()),
                                                "JPG", round(w * scale), round(h * scale))
            return total, indexes
        output = Path("output.pdf").resolve()
        if ext == "docx":
            doc = app.Documents.Open(str(source), ConfirmConversions=False, ReadOnly=True,
                                     AddToRecentFiles=False, Visible=False)
            doc.ExportAsFixedFormat(str(output), 17)
        else:
            doc = app.Workbooks.Open(str(source), UpdateLinks=0, ReadOnly=True, AddToMru=False)
            doc.ExportAsFixedFormat(0, str(output))
        return render_pdf(output, limit)
    finally:
        try:
            if doc is not None:
                if ext == "pptx":
                    doc.Close()
                else:
                    doc.Close(False)
        finally:
            if security is not None:
                app.AutomationSecurity = security
            # A shared, visible or populated instance must remain untouched.
            if owned_word and not app.Visible and app.Documents.Count == 0:
                app.Quit(False)


def render(ext, limit):
    assert ext in ("pptx", "docx", "xlsx", "pdf") and 1 <= limit <= 4
    source = Path("input." + ext).resolve()
    if ext == "pdf":
        return render_pdf(source, limit)
    # Reuse only the PDF produced for this immutable snapshot's first batch.
    if START > 1:
        for cached in ("input.pdf", "output.pdf"):
            if Path(cached).is_file():
                return render_pdf(cached, limit)
    validate_office(source)
    binary = shutil.which("soffice")
    if not binary and os.name == "nt":
        candidate = Path(os.environ["ProgramFiles"]) / "LibreOffice/program/soffice.com"
        if candidate.is_file():
            binary = str(candidate)
    if binary:
        subprocess.run([binary, "-env:UserInstallation=" + Path("profile").resolve().as_uri(),
                        "--headless", "--norestore", "--convert-to", "pdf", str(source)],
                       check=True, timeout=20, stdout=subprocess.DEVNULL)
        return render_pdf("input.pdf", limit)
    return office(source, ext, limit)


if __name__ == "__main__":
    START = int(sys.argv[3])
    total, indexes = render(sys.argv[1], int(sys.argv[2]))
    Path("pages.json").write_text(json.dumps([total, indexes]), encoding="utf-8")
