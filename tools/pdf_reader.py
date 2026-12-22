"""PDF ファイル読み込みツール

2段階の読み取り戦略:
1. OpenDataLoader PDF（推奨）— ベンチマーク1位。テーブル・スキャン・複雑レイアウト全対応
2. pdfminer.six（フォールバック）— Java不要。文字と罫線から単純な表を推定する。

OpenDataLoaderが使える場合は自動的にそちらを使う。
Java 11+が必要。入ってなければpdfminer.sixにフォールバック。
"""

from __future__ import annotations

import shutil
import tempfile
from bisect import bisect_right
from collections import defaultdict
from pathlib import Path

# OpenDataLoader が使えるか判定
_HAS_JAVA = shutil.which("java") is not None

try:
    import opendataloader_pdf
    _HAS_OPENDATALOADER = True
except ImportError:
    _HAS_OPENDATALOADER = False


def read_pdf(path: str | Path, max_pages: int | None = None) -> dict:
    """PDFファイルからテキストと表を抽出してdict形式で返す

    OpenDataLoaderが使える場合はそちらを優先。なければpdfminer.sixにフォールバック。

    Returns:
        {
            "filename": ファイル名,
            "total_pages": 総ページ数,
            "full_text": 全テキスト,
            "markdown": Markdown形式の全内容,
            "tables": 抽出された表のリスト,
            "extraction_method": 使用した抽出エンジン,
        }
    """
    if max_pages is not None and max_pages < 0:
        raise ValueError("max_pages must be non-negative")
    path = Path(path)

    if _HAS_OPENDATALOADER and _HAS_JAVA:
        return _read_with_opendataloader(path, max_pages)
    else:
        return _read_with_pdfminer(path, max_pages)


def _read_with_opendataloader(path: Path, max_pages: int | None = None) -> dict:
    """OpenDataLoader PDFで読み取り（高精度）"""
    with tempfile.TemporaryDirectory() as tmpdir:
        # Markdown + JSON で出力
        kwargs = {
            "input_path": [str(path)],
            "output_dir": tmpdir,
            "format": "markdown",
        }

        if max_pages:
            kwargs["pages"] = f"1-{max_pages}"

        opendataloader_pdf.convert(**kwargs)

        # 出力されたMarkdownファイルを読み込む
        md_files = list(Path(tmpdir).rglob("*.md"))
        if md_files:
            markdown = md_files[0].read_text(encoding="utf-8")
        else:
            markdown = ""

        # ページ数をカウント
        try:
            total_pages = _count_pages(path)
        except Exception:
            total_pages = markdown.count("---") + 1  # 概算

    # テーブルを抽出（Markdownのテーブル記法から）
    tables = _extract_tables_from_markdown(markdown)

    return {
        "filename": path.name,
        "total_pages": total_pages,
        "full_text": markdown,
        "markdown": markdown,
        "tables": tables,
        "has_tables": len(tables) > 0,
        "extraction_method": "opendataloader",
    }


def _count_pages(path: Path) -> int:
    """ページ上限がある時も、本文を解析せずに文書全体のページ数を得る。"""
    from pdfminer.pdfpage import PDFPage

    with path.open("rb") as stream:
        return sum(1 for _ in PDFPage.get_pages(stream, caching=False))


def _read_with_pdfminer(path: Path, max_pages: int | None = None) -> dict:
    """画像を変換せず、PDF の文字と罫線を読み取る。"""
    from pdfminer.high_level import extract_pages
    from pdfminer.layout import LAParams

    pages_text = []
    tables = []
    layout = LAParams(boxes_flow=None, all_texts=True)
    for page in extract_pages(path, maxpages=max_pages or 0, laparams=layout):
        rows, borders = _page_rows(page)
        pages_text.append("\n".join(
            " ".join(cell.get_text().strip() for cell in row) for row in rows
        ))
        tables.extend(_page_tables(rows, borders))

    return {
        "filename": path.name,
        "total_pages": _count_pages(path) if max_pages else len(pages_text),
        "full_text": "\n\n".join(pages_text),
        "markdown": "\n\n".join(
            f"## Page {i}\n\n{text}" for i, text in enumerate(pages_text, 1)
        ),
        "tables": tables,
        "has_tables": bool(tables),
        "extraction_method": "pdfminer.six (fallback)",
    }


def _middle_y(line) -> float:
    return (line.y0 + line.y1) / 2


def _page_rows(page):
    """PDF の座標は左下が原点。列ごとの文字列を上から行単位に並べ直す。"""
    from pdfminer.layout import LTContainer, LTLine, LTRect, LTTextLine

    lines = []
    edges = defaultdict(set)
    pending = list(page)
    while pending:
        item = pending.pop()
        if isinstance(item, LTTextLine):
            if item.get_text().strip():
                lines.append(item)
        elif isinstance(item, LTContainer):
            pending.extend(item)
        elif isinstance(item, (LTRect, LTLine)) and item.height > 1:
            span = round(item.y0), round(item.y1)
            if isinstance(item, LTRect) or item.width < 1:
                edges[span].update((round(item.x0), round(item.x1)))

    rows = []
    for line in sorted(lines, key=_middle_y, reverse=True):
        if not rows or _middle_y(rows[-1][0]) - _middle_y(line) > line.height / 3:
            rows.append([])
        rows[-1].append(line)
    borders = {span: sorted(xs) for span, xs in edges.items() if len(xs) >= 3}
    return [sorted(row, key=lambda cell: cell.x0) for row in rows], borders


def _ruled_cells(row, borders):
    """同じ高さに伸びる縦罫線で列を区切り、途中の空欄も残す。"""
    y = _middle_y(row[0])
    centers = [(line.x0 + line.x1) / 2 for line in row]
    left, right = min(centers), max(centers)
    for (bottom, top), xs in borders.items():
        if not (bottom < y < top and xs[0] <= left and right < xs[-1]):
            continue
        cells = [[] for _ in range(len(xs) - 1)]
        for x, line in zip(centers, row):
            cells[bisect_right(xs, x) - 1].append(line.get_text().strip())
        return xs, [" ".join(parts) for parts in cells]
    return None, [line.get_text().strip() for line in row]


def _aligned(previous, current) -> bool:
    """罫線がない表では左寄せ・右寄せのどちらの列も認識する。"""
    return len(previous) == len(current) and all(
        min(abs(a.x0 - b.x0), abs(a.x1 - b.x1)) <= 3
        for a, b in zip(previous, current)
    )


def _page_tables(rows, borders):
    # 罫線なしでは、通常の段組みの誤検出を減らすため連続3行を要する。
    group = []
    previous = []
    columns = None
    for row in rows:
        edges, cells = _ruled_cells(row, borders)
        if group and (
            columns != edges
            or (edges is None and not _aligned(previous, row))
            or _middle_y(previous[0]) - _middle_y(row[0]) > 5 * previous[0].height
        ):
            yield from _table_group(group, columns)
            group = []
        if len(cells) >= 2:
            group.append(cells)
        previous, columns = row, edges
    yield from _table_group(group, columns)


def _table_group(group, columns):
    if len(group) >= (2 if columns else 3):
        headers, *rows = group
        yield {
            "headers": headers,
            "rows": rows,
            "markdown": _table_to_markdown(headers, rows),
        }


def _extract_tables_from_markdown(md: str) -> list[dict]:
    """Markdownテキストからテーブルを抽出"""
    tables = []
    lines = md.split("\n")
    i = 0
    while i < len(lines):
        line = lines[i].strip()
        if line.startswith("|") and i + 1 < len(lines) and "---" in lines[i + 1]:
            # テーブル開始
            headers = [c.strip() for c in line.strip("|").split("|")]
            i += 2  # ヘッダー + セパレータをスキップ
            rows = []
            while i < len(lines) and lines[i].strip().startswith("|"):
                row = [c.strip() for c in lines[i].strip().strip("|").split("|")]
                rows.append(row)
                i += 1
            if headers and rows:
                tables.append({
                    "headers": headers,
                    "rows": rows,
                    "markdown": _table_to_markdown(headers, rows),
                })
        else:
            i += 1
    return tables


def _table_to_markdown(headers: list[str], rows: list[list[str]]) -> str:
    """テーブルをMarkdown形式に変換"""
    lines = []
    lines.append("| " + " | ".join(headers) + " |")
    lines.append("| " + " | ".join(["---"] * len(headers)) + " |")
    for row in rows:
        padded = row + [""] * (len(headers) - len(row))
        lines.append("| " + " | ".join(padded[:len(headers)]) + " |")
    return "\n".join(lines)


def read_pdf_tables_only(path: str | Path) -> list[dict]:
    """PDFから表だけを抽出する（決算書向け）"""
    result = read_pdf(path)
    return result["tables"]


def pdf_to_markdown(path: str | Path) -> str:
    """PDFの内容を全てMarkdown形式で返す"""
    result = read_pdf(path)
    return result["markdown"]


def get_extraction_engine() -> str:
    """現在使用可能な抽出エンジンを返す"""
    if _HAS_OPENDATALOADER and _HAS_JAVA:
        return "opendataloader (high accuracy)"
    else:
        reasons = []
        if not _HAS_OPENDATALOADER:
            reasons.append("opendataloader-pdf not installed")
        if not _HAS_JAVA:
            reasons.append("Java not found")
        return f"pdfminer.six (fallback: {', '.join(reasons)})"
