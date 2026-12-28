#!/usr/bin/env python3
"""Firma Ed25519 de SHA256SUMS.txt.

  sign.py keygen          crea la clave privada (nunca la sobrescribe) y muestra la pública
  sign.py sign <archivo>  escribe <archivo>.sig (firma cruda en base64 de los bytes exactos)
  sign.py selftest        firma y verifica un temporal con una clave de usar y tirar
"""
import base64
import sys
import tempfile
from pathlib import Path

try:
    from cryptography.exceptions import InvalidSignature
    from cryptography.hazmat.primitives import serialization as ser
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
except ImportError:
    sys.exit("Falta el paquete 'cryptography' (pip install cryptography)")

KEY = Path.home() / ".mxp-secretos" / "mxp-update-ed25519.pem"


def keygen(path=KEY):
    key = Ed25519PrivateKey.generate()
    pem = key.private_bytes(ser.Encoding.PEM, ser.PrivateFormat.PKCS8, ser.NoEncryption())
    path.parent.mkdir(parents=True, exist_ok=True)
    try:
        with open(path, "xb") as f:  # "x": falla si ya existe
            f.write(pem)
    except FileExistsError:
        sys.exit(f"Ya existe {path}: no se sobrescribe")
    raw = key.public_key().public_bytes(ser.Encoding.Raw, ser.PublicFormat.Raw)
    print(base64.b64encode(raw).decode())


def sign(target, path=KEY):
    if not path.is_file():
        sys.exit(f"Falta la clave privada {path} (sign.py keygen)")
    key = ser.load_pem_private_key(path.read_bytes(), password=None)
    data = Path(target).read_bytes()
    sig = key.sign(data)
    key.public_key().verify(sig, data)
    out = Path(f"{target}.sig")
    out.write_bytes(base64.b64encode(sig))
    print(f"Firmado: {out}")
    return out


def selftest():
    with tempfile.TemporaryDirectory() as d:
        key_path, target = Path(d) / "k.pem", Path(d) / "SHA256SUMS.txt"
        keygen(key_path)
        target.write_bytes(b"abc  archivo.exe")
        sig = base64.b64decode(sign(target, key_path).read_bytes())
        pub = ser.load_pem_private_key(key_path.read_bytes(), password=None).public_key()
        pub.verify(sig, target.read_bytes())
        try:
            pub.verify(sig, target.read_bytes() + b"\n")
        except InvalidSignature:
            print("selftest OK")
            return
        sys.exit("selftest FALLA: aceptó un archivo alterado")


if __name__ == "__main__":
    args = sys.argv[1:]
    if args == ["keygen"]:
        keygen()
    elif len(args) == 2 and args[0] == "sign":
        sign(args[1])
    elif args == ["selftest"]:
        selftest()
    else:
        sys.exit(__doc__)
