"""Check a locally built GitHubTurbo APK against the selected Cargo targets."""
import argparse
import pathlib
import struct
import zipfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
TARGETS = {
    'arm64-v8a': ('aarch64-linux-android', 183, 2),
    'armeabi-v7a': ('armv7-linux-androideabi', 40, 1),
    'x86_64': ('x86_64-linux-android', 62, 2),
}


def check(condition, message):
    if not condition:
        raise ValueError(message)


def verify_elf(name, data, machine, elf_class):
    check(data[:6] == b'\x7fELF' + bytes([elf_class, 1]), name + ' is not a little-endian ELF library')
    check(struct.unpack_from('<HH', data, 16) == (3, machine), name + ' wrong ELF type or architecture')
    is64 = elf_class == 2
    offset, = struct.unpack_from('<Q' if is64 else '<I', data, 32 if is64 else 28)
    stride, count = struct.unpack_from('<HH', data, 54 if is64 else 42)
    loaded = 0
    for i in range(count):
        header = struct.unpack_from('<IIQQQQQQ' if is64 else '<IIIIIIII', data, offset + stride * i)
        if header[0] == 1:  # PT_LOAD
            loaded += 1
            file_offset, address = header[2:4] if is64 else header[1:3]
            check(header[-1] >= 16384 and (address - file_offset) % 16384 == 0,
                  name + ' LOAD segment is not 16 KiB compatible')
    check(loaded > 0, name + ' has no LOAD segment')
    for method in ('call', 'resolve', 'isTarget'):
        symbol = ('Java_io_github_candytek_turbo_NativeCore_' + method).encode() + b'\0'
        check(symbol in data, name + ' missing JNI method ' + method)


def verify(apk_path, abis):
    with zipfile.ZipFile(apk_path) as apk, open(apk_path, 'rb') as raw:
        names = set(apk.namelist())
        check(len(names) == len(apk.namelist()), 'duplicate archive entries')
        check(apk.testzip() is None, 'APK checksum failure')
        check({'AndroidManifest.xml', 'classes.dex', 'assets/licenses.txt'} <= names, 'missing APK content')
        check(not any(n.lower().endswith(('.jks', '.p12', '.keystore', '.pem', '.key', 'config.json'))
                      for n in names), 'local key or configuration in archive')
        check({n for n in names if n.startswith('lib/')} ==
              {'lib/' + abi + '/libgithub_turbo.so' for abi in abis}, 'incorrect packaged libraries')
        for abi in abis:
            triple, machine, elf_class = TARGETS[abi]
            name = 'lib/' + abi + '/libgithub_turbo.so'
            info = apk.getinfo(name)
            check(info.compress_type == zipfile.ZIP_STORED, name + ' must be uncompressed')
            raw.seek(info.header_offset + 26)
            path_len, extra_len = struct.unpack('<HH', raw.read(4))
            check((info.header_offset + 30 + path_len + extra_len) % 16384 == 0,
                  name + ' APK offset is not 16 KiB aligned')
            data = apk.read(name)
            check(data == (ROOT / 'target' / triple / 'release/libgithub_turbo.so').read_bytes(),
                  name + ' differs from the Rust build')
            verify_elf(name, data, machine, elf_class)
            print(f'{abi}  {len(data):,} bytes  Cargo, JNI and 16 KiB alignment verified')


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('apk')
    parser.add_argument('abis', help='Comma-separated Android ABIs')
    args = parser.parse_args()
    verify(args.apk, args.abis.split(','))
