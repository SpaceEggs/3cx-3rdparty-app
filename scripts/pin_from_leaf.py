"""Hash one independently authenticated Tunnel server leaf. Does not establish trust."""
import argparse
import hashlib
import os
from pathlib import Path
import subprocess


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("leaf", type=Path, help="one verified PEM certificate")
    parser.add_argument("-o", "--output", type=Path, default=Path("pin.sha256"))
    args = parser.parse_args()
    try:
        pem = args.leaf.read_bytes().strip()
        if not (pem.startswith(b"-----BEGIN CERTIFICATE-----")
                and pem.endswith(b"-----END CERTIFICATE-----")
                and pem.count(b"-----BEGIN ") == 1):
            parser.error("expected a single certificate, without a chain or key")
        der = subprocess.check_output(
            ["openssl", "x509", "-inform", "PEM", "-outform", "DER"], input=pem
        )
        pin = hashlib.sha256(der).hexdigest()
        fd = os.open(args.output, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "w", encoding="ascii") as dest:
            dest.write(pin + "\n")
    except FileExistsError:
        parser.error("output exists, choose a new path and compare before rotation")
    except (OSError, subprocess.CalledProcessError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
