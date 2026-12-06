import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:gameremote/link.dart';

void main() {
  test('input packet matches the wire format in server/src/main.rs', () {
    final s = PadState()
      ..buttons = 0x1001
      ..lx = -32768
      ..ry = 32767
      ..rt = 255
      ..touchUs = 99;
    final b = ByteData.sublistView(encodeInput(s, 42, 123456));
    const le = Endian.little;
    expect(b.lengthInBytes, 36);
    expect([b.getUint8(0), b.getUint8(1)], [1, 1]);
    expect(b.getUint16(2, le), 0x1001);
    expect(b.getUint32(4, le), 42);
    expect(b.getUint64(8, le), 123456);
    expect(b.getUint64(16, le), 99);
    expect(b.getInt16(24, le), -32768);
    expect(b.getInt16(30, le), 32767);
    expect(b.getUint8(33), 255);
  });
}
