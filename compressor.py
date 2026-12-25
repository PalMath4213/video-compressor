#!/usr/bin/python3
"""Video Compressor: the window."""

import os
import re
import sys
from pathlib import Path

from PySide6.QtCore import QSettings, Qt, QThread, QUrl, Signal
from PySide6.QtGui import QDesktopServices, QIcon
from PySide6.QtWidgets import (
    QAbstractItemView, QApplication, QButtonGroup, QComboBox, QDoubleSpinBox, QFileDialog,
    QFormLayout, QFrame, QHBoxLayout, QHeaderView, QLabel, QMessageBox, QProgressBar,
    QPushButton, QStackedWidget, QTableWidget, QTableWidgetItem, QVBoxLayout, QWidget,
)

import engine

STYLE = """
* { font-size: 14px; }
QWidget { background: #17191f; color: #e8eaf0; }
QLabel#title { font-size: 22px; font-weight: 700; }
QLabel#note { color: #a4a9b8; }
QLabel#warning { color: #ffc46b; }
QFrame#panel { background: #20232c; border-radius: 10px; }
QFrame#panel QLabel, QFrame#panel QStackedWidget, QFrame#panel QWidget#page { background: transparent; }
QPushButton { background: #2c303c; border: 1px solid #3a3f4e; border-radius: 7px; padding: 8px 14px; }
QPushButton:hover { background: #363b49; }
QPushButton:focus, QComboBox:focus, QDoubleSpinBox:focus { border-color: #7f9cff; }
QPushButton:disabled { color: #6d7280; }
QPushButton:checked { background: #4562d8; border-color: #4562d8; color: white; font-weight: 600; }
QPushButton#start { background: #4562d8; border-color: #4562d8; color: white; font-weight: 700; padding: 10px 26px; }
QPushButton#start:hover { background: #5270e6; }
QPushButton#start:disabled { background: #2c303c; border-color: #2c303c; color: #6d7280; }
QComboBox, QDoubleSpinBox { background: #2c303c; border: 1px solid #3a3f4e; border-radius: 7px; padding: 6px 10px; min-width: 150px; }
QComboBox::drop-down { border: none; width: 26px; }
QComboBox::down-arrow { image: url("ARROW"); width: 12px; height: 12px; }
QComboBox QAbstractItemView { background: #2c303c; selection-background-color: #4562d8; }
QTableWidget { background: #20232c; border: 1px solid #2f3340; border-radius: 10px; gridline-color: transparent; }
QTableWidget::item { padding: 6px; }
QTableWidget::item:selected { background: #333a52; color: white; }
QTableWidget QLineEdit { background: #17191f; border: 1px solid #7f9cff; padding: 2px; }
QHeaderView::section { background: #20232c; color: #a4a9b8; border: none; padding: 8px 6px; }
QProgressBar { background: #2c303c; border: none; border-radius: 5px; height: 10px; }
QProgressBar::chunk { background: #4562d8; border-radius: 5px; }
"""

STYLE = STYLE.replace("ARROW", (Path(__file__).resolve().parent / "arrow.svg").as_posix())

FILE, NAME, SIZE, STATUS = range(4)


def format_size(size):
    mb = size / engine.MB
    return f"{mb / 1000:.2f} GB" if mb >= 1000 else f"{mb:.1f} MB"


class Worker(QThread):
    progressed = Signal(int, float, str)
    succeeded = Signal(int, str, bool)
    failed = Signal(int, str)

    def __init__(self, queue, options):
        super().__init__()
        self.queue, self.options = queue, options
        self.current, self.stopped = None, False

    def stop(self):
        self.stopped = True
        if self.current:
            self.current.cancel()

    def run(self):
        for row, source, target in self.queue:
            if self.stopped:
                self.failed.emit(row, "Cancelled")
                continue
            self.current = engine.Compression(
                source, target, self.options,
                lambda p, t, r=row: self.progressed.emit(r, p, t))
            if self.stopped:
                self.current.cancel()
            try:
                final = self.current.run()
                self.succeeded.emit(row, str(final), self.current.fell_back)
            except engine.Cancelled:
                self.failed.emit(row, "Cancelled")
            except Exception as e:  # one broken video must not stop the others
                self.failed.emit(row, str(e))


class Window(QWidget):
    def __init__(self):
        super().__init__()
        self.setWindowTitle("Video Compressor")
        self.resize(900, 720)
        self.setAcceptDrops(True)
        self.settings = QSettings("video-compressor", "video-compressor")
        self.worker = None
        self.updating = False
        self.folder = self.settings.value("folder", "")
        if self.folder and not Path(self.folder).is_dir():
            self.folder = ""

        title = QLabel("Video Compressor", objectName="title")
        self.add_button = QPushButton("Add videos")
        self.add_button.clicked.connect(self.pick_videos)
        self.remove_button = QPushButton("Remove")
        self.remove_button.setToolTip("Removes the selected rows from the list. The videos stay where they are.")
        self.remove_button.clicked.connect(self.remove_selected)
        top = QHBoxLayout()
        top.addWidget(title)
        top.addStretch()
        top.addWidget(self.remove_button)
        top.addWidget(self.add_button)

        self.table = QTableWidget(0, 4)
        self.table.setHorizontalHeaderLabels(["Video", "Compressed file name", "Size", "Status"])
        self.table.verticalHeader().hide()
        self.table.verticalHeader().setDefaultSectionSize(40)
        self.table.setSelectionBehavior(QAbstractItemView.SelectRows)
        self.table.setEditTriggers(QAbstractItemView.DoubleClicked | QAbstractItemView.SelectedClicked
                                     | QAbstractItemView.EditKeyPressed)
        header = self.table.horizontalHeader()
        header.setDefaultAlignment(Qt.AlignLeft | Qt.AlignVCenter)
        header.setSectionResizeMode(FILE, QHeaderView.Stretch)
        header.setSectionResizeMode(NAME, QHeaderView.Stretch)
        header.setSectionResizeMode(SIZE, QHeaderView.ResizeToContents)
        header.setSectionResizeMode(STATUS, QHeaderView.Fixed)
        self.table.setColumnWidth(STATUS, 210)
        self.table.itemChanged.connect(self.name_changed)
        self.empty_label = QLabel("Drop videos here, or press “Add videos”",
                            objectName="note", alignment=Qt.AlignCenter)
        self.stack = QStackedWidget()
        self.stack.addWidget(self.empty_label)
        self.stack.addWidget(self.table)

        # Presets
        self.preset = QButtonGroup(self)
        preset_row = QHBoxLayout()
        for i, name in enumerate(("Discord", "WhatsApp", "Custom")):
            b = QPushButton(name, checkable=True)
            self.preset.addButton(b, i)
            preset_row.addWidget(b, 1)

        self.discord = self.make_combo([("20 MB (free)", 20), ("50 MB (Nitro Basic)", 50),
                                    ("500 MB (Nitro)", 500)])
        self.mode = self.make_combo([("Choose the quality", "quality"), ("Choose the maximum size", "size")])
        self.quality = self.make_combo([("Very high", 18), ("High", 22), ("Medium", 26),
                                    ("Low", 30), ("Lowest", 35)], 2)
        self.mb = QDoubleSpinBox(minimum=1, maximum=100000, value=25, decimals=1, suffix=" MB")
        self.mb.setButtonSymbols(QDoubleSpinBox.NoButtons)
        self.resolution = self.make_combo([("Same as original", None), ("1440p", 1440), ("1080p", 1080),
                                        ("720p", 720), ("480p", 480), ("360p", 360)])
        self.fps = self.make_combo([("Same as original", None), ("60 fps", 60), ("30 fps", 30), ("24 fps", 24)])
        self.audio = self.make_combo([("Automatic", None), ("192 kbps", 192), ("128 kbps", 128),
                                  ("96 kbps", 96), ("64 kbps", 64), ("No audio", 0)])
        self.speed = self.make_combo([("Fast", "veryfast"), ("Normal", "medium"),
                                     ("Slow, compresses better", "slow")], 1)
        self.pages = QStackedWidget()
        p1 = QWidget(objectName="page")
        f = QFormLayout(p1)
        f.addRow("Limit", self.discord)
        f.addRow(QLabel("Resolution and frame rate adapt automatically to stay sharp below the limit.",
                        objectName="note", wordWrap=True))
        p2 = QWidget(objectName="page")
        f = QFormLayout(p2)
        f.addRow(QLabel("The video stays below 64 MB.\nResolution and frame rate adapt automatically.",
                        objectName="note", wordWrap=True))
        p3 = QWidget(objectName="page")
        columns = QHBoxLayout(p3)
        self.form = QFormLayout()
        self.form.addRow("Mode", self.mode)
        self.form.addRow("Quality", self.quality)
        self.form.addRow("Maximum size", self.mb)
        self.form.addRow("Speed", self.speed)
        right = QFormLayout()
        right.addRow("Resolution", self.resolution)
        right.addRow("Frame rate", self.fps)
        right.addRow("Audio", self.audio)
        columns.addLayout(self.form, 1)
        columns.addSpacing(24)
        columns.addLayout(right, 1)
        for p in (p1, p2, p3):
            p.layout().setContentsMargins(0, 0, 0, 0)
            self.pages.addWidget(p)

        # Format and codec, shared by all presets
        self.container = self.make_combo([(".mp4", ".mp4"), (".mkv", ".mkv"), (".mov", ".mov")])
        self.codec = self.make_combo([("H.264 (compatible)", "h264"), ("H.265 (smaller)", "h265")])
        self.engine = self.make_combo([("Processor", False)])
        if engine.find_gpu():
            self.engine.addItem("Graphics card", True)
        file_row = QHBoxLayout()
        file_row.addWidget(QLabel("Format"))
        file_row.addWidget(self.container)
        file_row.addSpacing(10)
        file_row.addWidget(QLabel("Codec"))
        file_row.addWidget(self.codec)
        file_row.addSpacing(10)
        file_row.addWidget(QLabel("Use"))
        file_row.addWidget(self.engine)
        file_row.addStretch()
        self.warning = QLabel(objectName="warning", wordWrap=True)

        self.panel = QFrame(objectName="panel")
        r = QVBoxLayout(self.panel)
        r.setContentsMargins(16, 16, 16, 16)
        r.setSpacing(14)
        r.addLayout(preset_row)
        r.addWidget(self.pages)
        r.addLayout(file_row)
        r.addWidget(self.warning)

        self.folder_label = QLabel(objectName="note")
        self.folder_button = QPushButton("Change")
        self.folder_button.clicked.connect(self.pick_folder)
        self.original_button = QPushButton("Next to original")
        self.original_button.clicked.connect(lambda: self.set_folder(""))
        self.open_button = QPushButton("Open folder")
        self.open_button.setEnabled(False)
        self.open_button.clicked.connect(self.open_folder)
        folder_row = QHBoxLayout()
        folder_row.addWidget(QLabel("Save to"))
        folder_row.addWidget(self.folder_label, 1)
        folder_row.addWidget(self.original_button)
        folder_row.addWidget(self.folder_button)

        self.bar = QProgressBar(maximum=1000, textVisible=False)
        self.start_button = QPushButton("Compress", objectName="start")
        self.start_button.clicked.connect(self.start_or_stop)
        bottom = QHBoxLayout()
        bottom.addWidget(self.bar, 1)
        bottom.addWidget(self.open_button)
        bottom.addWidget(self.start_button)

        layout = QVBoxLayout(self)
        layout.setContentsMargins(20, 20, 20, 20)
        layout.setSpacing(14)
        layout.addLayout(top)
        layout.addWidget(self.stack, 1)
        layout.addWidget(self.panel)
        layout.addLayout(folder_row)
        layout.addLayout(bottom)

        self.remembered = {
            "discord": self.discord, "mode": self.mode, "quality": self.quality,
            "resolution": self.resolution, "fps": self.fps, "audio": self.audio,
            "speed": self.speed, "container": self.container, "codec": self.codec,
            "engine": self.engine,
        }
        for name, combo in self.remembered.items():
            i = combo.findText(self.settings.value(name, ""))
            if i >= 0:
                combo.setCurrentIndex(i)
        self.mb.setValue(float(self.settings.value("mb", 25)))
        (self.preset.button(int(self.settings.value("preset", 0))) or self.preset.button(0)).setChecked(True)

        self.preset.idToggled.connect(lambda *_: self.refresh())
        self.mode.currentIndexChanged.connect(self.refresh)
        self.codec.currentIndexChanged.connect(self.refresh)
        self.engine.currentIndexChanged.connect(self.refresh)
        self.container.currentIndexChanged.connect(self.container_changed)
        self.set_folder(self.folder)
        self.refresh()

    @staticmethod
    def make_combo(choices, index=0):
        c = QComboBox()
        for text, value in choices:
            c.addItem(text, value)
        c.setCurrentIndex(index)
        return c

    # --- video list ---

    def dragEnterEvent(self, e):
        if e.mimeData().hasUrls() and not self.worker:
            e.acceptProposedAction()

    def dropEvent(self, e):
        self.add_videos([u.toLocalFile() for u in e.mimeData().urls() if u.isLocalFile()])

    def pick_videos(self):
        filters = " ".join("*" + x for x in sorted(engine.VIDEO_EXTENSIONS))
        paths, _ = QFileDialog.getOpenFileNames(
            self, "Choose videos", self.settings.value("last_folder", str(Path.home())),
            f"Video ({filters});;All files (*)")
        if paths:
            self.settings.setValue("last_folder", str(Path(paths[0]).parent))
            self.add_videos(paths)

    def add_videos(self, paths):
        present = {self.table.item(r, FILE).data(Qt.UserRole) for r in range(self.table.rowCount())}
        rejected = []
        self.updating = True
        for p in map(Path, paths):
            if str(p) in present:
                continue
            try:
                info = engine.probe(p)
            except (engine.CompressorError, OSError) as e:
                rejected.append(f"{p.name}: {e}")
                continue
            present.add(str(p))
            r = self.table.rowCount()
            self.table.insertRow(r)
            minutes, seconds = divmod(round(info.duration), 60)
            cells = [p.name, f"{p.stem} compressed{self.container.currentData()}", format_size(info.size), "Ready"]
            for c, text in enumerate(cells):
                item = QTableWidgetItem(text)
                if c != NAME:
                    item.setFlags(item.flags() & ~Qt.ItemIsEditable)
                self.table.setItem(r, c, item)
            self.table.item(r, FILE).setData(Qt.UserRole, str(p))
            self.table.item(r, FILE).setToolTip(
                f"{p}\n{info.width}×{info.height}, {info.fps:.0f} fps, {minutes}:{seconds:02d}")
            self.table.item(r, NAME).setToolTip("Double-click to change the name or extension")
        self.updating = False
        self.refresh()
        if rejected:
            QMessageBox.warning(self, "Some files were not added", "\n".join(rejected))

    def remove_selected(self):
        for r in sorted({i.row() for i in self.table.selectedIndexes()}, reverse=True):
            self.table.removeRow(r)
        self.refresh()

    def name_changed(self, item):
        """A typed extension counts too: video.mkv really becomes an mkv."""
        if self.updating or item.column() != NAME:
            return
        name = item.text().strip()
        name = re.sub(r'[<>:"/\\|?*\x00-\x1f]', "-", name)  # not allowed in Windows file names
        base = Path(name)
        if base.suffix.lower() in engine.CONTAINERS:
            name = base.stem + base.suffix.lower()
        elif base.suffix.lower() in engine.VIDEO_EXTENSIONS:
            name = base.stem + self.container.currentData()
        else:
            original = Path(self.table.item(item.row(), FILE).text()).stem
            clean = name.strip(". ") or f"{original} compressed"
            name = clean + self.container.currentData()
        self.updating = True
        item.setText(name)
        self.updating = False
        self.mark_ready(item.row())
        self.refresh()

    def container_changed(self):
        self.updating = True
        for r in range(self.table.rowCount()):
            item = self.table.item(r, NAME)
            item.setText(Path(item.text()).stem + self.container.currentData())
        self.updating = False
        self.refresh()

    def mark_ready(self, row):
        self.set_status(row, "Ready")

    def set_status(self, row, text):
        self.table.item(row, STATUS).setText(text)
        self.table.item(row, STATUS).setToolTip(text)

    # --- options ---

    def pick_folder(self):
        c = QFileDialog.getExistingDirectory(self, "Where should videos be saved?", self.folder or str(Path.home()))
        if c:
            self.set_folder(c)

    def set_folder(self, folder):
        self.folder = folder
        self.folder_label.setText(folder or "Same folder as the original video")
        self.original_button.setVisible(bool(folder))

    def refresh(self, *_):
        i = self.preset.checkedId()
        self.pages.setCurrentIndex(i)
        by_size = self.mode.currentData() == "size"
        self.form.setRowVisible(self.quality, not by_size)
        self.form.setRowVisible(self.mb, by_size)
        self.form.setRowVisible(self.speed, not self.engine.currentData())

        extensions = {Path(self.table.item(r, NAME).text()).suffix
                      for r in range(self.table.rowCount())} or {self.container.currentData()}
        h265 = self.codec.currentData() == "h265"
        warning = ""
        if i == 0 and (h265 or extensions != {".mp4"}):
            warning = "On Discord this may not play in chat for everyone. The safest choice is .mp4 with H.264."
        elif i == 1 and (h265 or extensions != {".mp4"}):
            warning = "WhatsApp may reject this or only send it as a document. The safest choice is .mp4 with H.264."
        self.warning.setText(warning)
        self.warning.setVisible(bool(warning))

        busy = self.worker is not None
        rows = self.table.rowCount()
        self.stack.setCurrentIndex(1 if rows else 0)
        for w in (self.panel, self.add_button, self.folder_button, self.original_button):
            w.setEnabled(not busy)
        self.remove_button.setEnabled(bool(rows) and not busy)
        self.start_button.setEnabled(bool(rows))
        self.start_button.setText("Stop" if busy else "Compress")

    def options(self):
        codec, gpu = self.codec.currentData(), self.engine.currentData()
        i = self.preset.checkedId()
        if i == 0:
            return engine.Options(codec, limit_mb=self.discord.currentData(), gpu=gpu)
        if i == 1:
            return engine.Options(codec, limit_mb=64, gpu=gpu)
        # At the same number, H.265 is about 3 points less compressed than H.264
        crf = self.quality.currentData() + (3 if codec == "h265" else 0)
        return engine.Options(
            codec, limit_mb=self.mb.value() if self.mode.currentData() == "size" else None,
            crf=crf, max_side=self.resolution.currentData(), max_fps=self.fps.currentData(),
            audio_kbps=self.audio.currentData(), speed=self.speed.currentData(), gpu=gpu)

    # --- compression ---

    def start_or_stop(self):
        if self.worker:
            self.start_button.setEnabled(False)
            self.worker.stop()
            return
        self.save_settings()
        rows = [r for r in range(self.table.rowCount())
                 if not self.table.item(r, STATUS).text().startswith("Done")]
        if not rows:  # all done already: run again, maybe with other options
            rows = list(range(self.table.rowCount()))
        queue = []
        for r in rows:
            source = Path(self.table.item(r, FILE).data(Qt.UserRole))
            folder = Path(self.folder) if self.folder else source.parent
            queue.append((r, source, folder / self.table.item(r, NAME).text()))
            self.set_status(r, "Waiting")
        self.position = {r: n for n, r in enumerate(rows)}
        self.bar.setValue(0)
        self.table.setEditTriggers(QAbstractItemView.NoEditTriggers)
        self.worker = Worker(queue, self.options())
        self.worker.progressed.connect(self.on_progress)
        self.worker.succeeded.connect(self.succeeded)
        self.worker.failed.connect(self.mark_done)
        self.worker.finished.connect(self.all_done)
        self.worker.start()
        self.refresh()

    def on_progress(self, row, fraction, text):
        self.set_status(row, f"{text} {fraction:.0%}")
        self.bar.setValue(int((self.position[row] + fraction) / len(self.position) * 1000))

    def succeeded(self, row, path, fell_back):
        before = Path(self.table.item(row, FILE).data(Qt.UserRole)).stat().st_size
        after = Path(path).stat().st_size
        change = round((after / before - 1) * 100)
        self.last_output = str(Path(path).parent)
        self.open_button.setEnabled(True)
        self.mark_done(row, f"Done: {format_size(after)} ({change:+d}%)")
        self.table.item(row, STATUS).setToolTip(
            path + ("\nThe graphics card could not do it: the processor did the work." if fell_back else ""))

    def mark_done(self, row, text):
        self.set_status(row, text)
        self.bar.setValue(int((self.position[row] + 1) / len(self.position) * 1000))

    def all_done(self):
        self.worker.wait()
        self.worker = None
        self.table.setEditTriggers(QAbstractItemView.DoubleClicked | QAbstractItemView.SelectedClicked
                                     | QAbstractItemView.EditKeyPressed)
        self.refresh()

    def open_folder(self):
        QDesktopServices.openUrl(QUrl.fromLocalFile(self.last_output))

    def save_settings(self):
        for name, combo in self.remembered.items():
            self.settings.setValue(name, combo.currentText())
        self.settings.setValue("mb", self.mb.value())
        self.settings.setValue("preset", self.preset.checkedId())
        self.settings.setValue("folder", self.folder)

    def closeEvent(self, e):
        if self.worker:
            r = QMessageBox.question(self, "Compression in progress", "Stop everything and quit?")
            if r != QMessageBox.Yes:
                e.ignore()
                return
            if self.worker:
                self.worker.stop()
                self.worker.wait()
        self.save_settings()
        e.accept()


def self_test(source, target):
    """Used by the release builds: check that window, ffmpeg and both encoders work."""
    app = QApplication(sys.argv[:1])
    app.setStyleSheet(STYLE)
    Window().grab()
    for codec in engine.ENCODERS:
        for limit in (1, None):
            result = engine.Compression(source, target, engine.Options(codec, limit_mb=limit)).run()
            if engine.probe(result).duration <= 0 or (limit and result.stat().st_size > limit * engine.MB):
                raise SystemExit(f"{codec} failed")


def main():
    if getattr(sys, "frozen", False) and sys.platform == "linux":
        # The packaged app's libraries must not leak into the system's ffmpeg or file manager
        original = os.environ.pop("LD_LIBRARY_PATH_ORIG", None)
        os.environ.pop("LD_LIBRARY_PATH", None)
        if original:
            os.environ["LD_LIBRARY_PATH"] = original
    if len(sys.argv) == 4 and sys.argv[1] == "--self-test":
        self_test(*sys.argv[2:])
        return
    app = QApplication(sys.argv)
    app.setApplicationName("Video Compressor")
    app.setStyle("Fusion")
    app.setStyleSheet(STYLE)
    app.setWindowIcon(QIcon(str(Path(__file__).resolve().parent / "icon.png")))
    f = Window()
    f.show()
    if len(sys.argv) > 1:
        f.add_videos([str(Path(p).absolute()) for p in sys.argv[1:]])
    sys.exit(app.exec())


if __name__ == "__main__":
    main()
