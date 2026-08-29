# -*- mode: python ; coding: utf-8 -*-
"""
Build de MXP Denoiser (PyInstaller 6, one-folder).

Compilar DESDE LA RAÍZ del proyecto:
    pyinstaller --noconfirm scripts/build.spec

Se han retirado block_cipher, a.zipped_data, a.zipfiles, win_no_prefer_redirects
y win_private_assemblies: son claves de PyInstaller 5 que en la versión 6 —la
que declara requirements.txt— se ignoran por completo, así que solo servían
para dar la falsa impresión de que hacían algo.
"""
import sys
from pathlib import Path

from PyInstaller.utils.hooks import collect_data_files, collect_submodules
from PyInstaller.utils.win32.versioninfo import (
    VSVersionInfo, FixedFileInfo, StringFileInfo, StringTable,
    StringStruct, VarFileInfo, VarStruct,
)

_ROOT = Path(SPECPATH).parent
sys.path.insert(0, str(_ROOT))
from mxp_common.version import (  # noqa: E402
    __version__, APP_NAME, COMPANY_NAME, COPYRIGHT, DESCRIPTION, version_info_4,
)

hidden_imports = (
    collect_submodules('df') +
    collect_submodules('deepfilternet') +
    collect_submodules('torchaudio') +
    collect_submodules('customtkinter') +
    collect_submodules('tkinterdnd2') +
    collect_submodules('pygame') +
    ['soundfile', 'numpy']
    # scipy estaba aquí sin estar en requirements.txt ni instalado en el venv,
    # así que collect nunca lo encontraba. Se retira: si algún día hace falta,
    # que entre por requirements.txt primero.
)

datas = (
    collect_data_files('customtkinter')
    + collect_data_files('tkinterdnd2')
    + collect_data_files('df')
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
    noarchive=False,
)

pyz = PYZ(a.pure)

# Recurso de versión de Windows, generado desde mxp_common/version.py para que
# la versión del .exe, la de la app, la del instalador y la que compara el
# updater sean siempre el mismo número.
version_resource = VSVersionInfo(
    ffi=FixedFileInfo(
        filevers=tuple(int(p) for p in version_info_4().split('.')),
        prodvers=tuple(int(p) for p in version_info_4().split('.')),
        mask=0x3f, flags=0x0, OS=0x40004, fileType=0x1, subtype=0x0,
        date=(0, 0),
    ),
    kids=[
        StringFileInfo([StringTable('040a04b0', [
            StringStruct('CompanyName', COMPANY_NAME),
            StringStruct('FileDescription', DESCRIPTION),
            StringStruct('FileVersion', __version__),
            StringStruct('InternalName', APP_NAME),
            StringStruct('LegalCopyright', COPYRIGHT),
            StringStruct('OriginalFilename', 'MXP_Denoiser.exe'),
            StringStruct('ProductName', APP_NAME),
            StringStruct('ProductVersion', __version__),
        ])]),
        # 0x040a = español, 1200 = Unicode
        VarFileInfo([VarStruct('Translation', [0x040a, 1200])]),
    ],
)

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
    version=version_resource,
)

coll = COLLECT(
    exe,
    a.binaries,
    a.datas,
    strip=False,
    upx=True,
    upx_exclude=[],
    name='MXP_Denoiser',
)
