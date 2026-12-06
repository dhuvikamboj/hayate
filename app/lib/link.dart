// UDP link to the host. Wire format is documented in server/src/main.rs.
import 'dart:async';
import 'dart:developer' show Timeline;
import 'dart:io';
import 'dart:typed_data';

const hostPort = 7777;
const _le = Endian.little;

class PadState {
  int buttons = 0; // XInput bit layout
  int lx = 0, ly = 0, rx = 0, ry = 0; // -32768..32767, +y = up
  int lt = 0, rt = 0; // 0..255
  int touchUs = 0; // timestamp of the touch that produced this state

  bool sameAs(PadState o) =>
      buttons == o.buttons &&
      lx == o.lx &&
      ly == o.ly &&
      rx == o.rx &&
      ry == o.ry &&
      lt == o.lt &&
      rt == o.rt;

  void copyFrom(PadState o) {
    buttons = o.buttons;
    lx = o.lx;
    ly = o.ly;
    rx = o.rx;
    ry = o.ry;
    lt = o.lt;
    rt = o.rt;
    touchUs = o.touchUs;
  }
}

Uint8List encodeInput(PadState s, int seq, int sendUs) {
  final b = ByteData(36)
    ..setUint8(0, 1)
    ..setUint8(1, 1)
    ..setUint16(2, s.buttons, _le)
    ..setUint32(4, seq, _le)
    ..setUint64(8, sendUs, _le)
    ..setUint64(16, s.touchUs, _le)
    ..setInt16(24, s.lx, _le)
    ..setInt16(26, s.ly, _le)
    ..setInt16(28, s.rx, _le)
    ..setInt16(30, s.ry, _le)
    ..setUint8(32, s.lt)
    ..setUint8(33, s.rt);
  return b.buffer.asUint8List();
}

/// Microseconds on the monotonic clock (CLOCK_MONOTONIC, same base as Android touch timestamps).
int nowUs() => Timeline.now;

class Link {
  Link(this.host, this.port);
  final InternetAddress host;
  final int port;
  final pad = PadState();

  RawDatagramSocket? _sock;
  Timer? _heartbeat;
  // Seeded from wall-clock ms so a restarted app always continues above the old sequence
  // numbers; the host treats a big backwards jump as a restart anyway.
  int _seq = DateTime.now().millisecondsSinceEpoch & 0x3fffffff;
  int _lastSendUs = 0;

  // Stats for the current window.
  final _rttUs = <int>[];
  int _sent = 0;
  int _injectNs = 0;
  final _touchToSendUs = <int>[];

  Future<void> start() async {
    final sock = await RawDatagramSocket.bind(InternetAddress.anyIPv4, 0);
    _sock = sock;
    sock.listen((e) {
      if (e != RawSocketEvent.read) return;
      for (Datagram? d = sock.receive(); d != null; d = sock.receive()) {
        _onEcho(d.data);
      }
    });
    // Heartbeat: resend full state so the WiFi radio never naps (power save = 50-200 ms
    // spikes) and a lost packet is replaced within 4 ms.
    _heartbeat = Timer.periodic(const Duration(milliseconds: 4), (_) {
      if (nowUs() - _lastSendUs >= 3500) _send();
    });
  }

  /// Call right after pad changed because of a touch.
  void sendNow() {
    final d = nowUs() - pad.touchUs;
    if (d >= 0 && d < 500000)
      _touchToSendUs.add(d); // ignore if clocks turn out not to match
    _send();
  }

  void _send() {
    final now = nowUs();
    _seq = (_seq + 1) & 0xffffffff;
    _sock?.send(encodeInput(pad, _seq, now), host, port);
    _lastSendUs = now;
    _sent++;
  }

  void _onEcho(Uint8List data) {
    if (data.length != 28 || data[0] != 2) return;
    final b = ByteData.sublistView(data);
    _rttUs.add(nowUs() - b.getUint64(8, _le));
    _injectNs = b.getUint32(24, _le);
  }

  /// One-line summary of the window since the last call, then resets it.
  String takeStats() {
    final r = _rttUs..sort();
    String ms(int us) => (us / 1000).toStringAsFixed(1);
    String pct(double p) =>
        r.isEmpty ? '-' : ms(r[((r.length - 1) * p).round()]);
    final loss = _sent == 0 ? 0 : 100 * (1 - r.length / _sent);
    // Event time comes in whole ms (MotionEvent.getEventTime), so this reads 0-1 ms high.
    final t = _touchToSendUs..sort();
    final touch = t.isEmpty
        ? '-'
        : '${ms(t[(t.length - 1) ~/ 2])}/${ms(t[((t.length - 1) * .99).round()])} (${t.length})';
    final s =
        'RTT p50 ${pct(.5)}  p99 ${pct(.99)}  max ${pct(1)} ms   '
        'loss ${loss.clamp(0, 100).toStringAsFixed(1)}%   ${_sent * 2} pkt/s   '
        'inject ${(_injectNs / 1000).toStringAsFixed(0)} µs   touch→send p50/p99 $touch ms';
    r.clear();
    t.clear();
    _sent = 0;
    return s;
  }

  void close() {
    _heartbeat?.cancel();
    _sock?.close();
  }
}
