"""Read two pinned public executables offline from their official SDK packages."""
import hashlib
import json
from pathlib import Path
import struct
import subprocess
import sys

INPUTS = [
    ("old","native.shell","0.1.0","Shell.exe","2a0283861c95badc1ba7d92d8f134afc6272521c3b3c73f2fd8f10ff31d81ebc","9e0df09e8dcc8a6f2a4a750aa69bd18d0f138da426f5cffd2ef2722710aeec2c"),
    ("hub","native.hub","0.6.7","Hub.exe","6fad51c4d6956f5c1524beb84625ea1ae7104f5bdf43374db3ac105b21fab438","170a987237ef2be4fcfdfe0df46a28fca1416b913c3364edf06c342c2ec0eefb"),
]
for (target, app, version, exe, asset_sha, exe_sha), file in zip(INPUTS, sys.argv[1:], strict=True):
    data = Path(file).read_bytes()
    assert hashlib.sha256(data).hexdigest() == asset_sha and data[-8:] == b"NATIVE\x01\0"
    n,m = struct.unpack_from("<QI",data,len(data)-52)
    manifest_at = len(data)-m-52
    payload_at = manifest_at-n
    assert payload_at>1 and 0<m<8192 and hashlib.sha256(data[payload_at:-52]).digest()==data[-40:-8]
    manifest=json.loads(data[manifest_at:-52])
    assert (manifest["id"],manifest["version"],manifest["exe"])==(app,version,exe)
    payload=subprocess.run(["zstd","-qd","--stdout"],input=data[payload_at:manifest_at],capture_output=True,check=True).stdout
    i=0
    extracted=False
    while i<len(payload):
        name_len,=struct.unpack_from("<H",payload,i)
        name=payload[i+2:i+2+name_len].decode()
        i+=name_len+2
        length,=struct.unpack_from("<Q",payload,i)
        i+=8
        assert i+length<=len(payload)
        if name==exe:
            blob=payload[i:i+length]
            assert not extracted and blob.startswith(b"MZ") and hashlib.sha256(blob).hexdigest()==exe_sha
            out=Path("v5-fixtures")/target
            out.mkdir(parents=True,exist_ok=True)
            (out/exe).write_bytes(blob)
            print(target,exe,exe_sha)
            extracted=True
        i+=length
    assert extracted
