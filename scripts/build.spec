# -*- mode: python ; coding: utf-8 -*-
import os
import sys
from PyInstaller.utils.hooks import collect_data_files, collect_submodules

block_cipher = None

hidden_imports = (
    collect_submodules('df') +
    collect_submodules('deepfilternet') +
    collect_submodules('torchaudio') +
    collect_submodules('customtkinter') +
    collect_submodules('tkinterdnd2') +
    collect_submodules('pygame') +
    ['soundfile', 'scipy', 'numpy']
)

datas = (
    collect_data_files('customtkinter') + collect_data_files('tkinterdnd2') + collect_data_files('df')
    + [('../assets', 'assets')]
)

a = Analysis(
    ['../MXPDENOISER.pyw'],
    pathex=['..'],
    binaries=[],
    datas=datas,
    hiddenimports=hidden_imports,
    hookspath=[],
    hooksconfig={},
    runtime_hooks=[],
    excludes=['matplotlib', 'IPython', 'notebook'],
    win_no_prefer_redirects=False,
    win_private_assemblies=False,
    cipher=block_cipher,
    noarchive=False,
)

pyz = PYZ(a.pure, a.zipped_data, cipher=block_cipher)

exe = EXE(
    pyz,
    a.scripts,
    [],
    exclude_binaries=True,
    name='MXP_Denoiser',
    debug=False,
    bootloader_ignore_signals=False,
    strip=False,
    upx=True,
    console=False,
    disable_windowed_traceback=False,
    argv_emulation=False,
    target_arch=None,
    codesign_identity=None,
    entitlements_file=None,
    icon='../assets/logo.ico',
)

coll = COLLECT(
    exe,
    a.binaries,
    a.zipfiles,
    a.datas,
    strip=False,
    upx=True,
    upx_exclude=[],
    name='MXP_Denoiser',
)
