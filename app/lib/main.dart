import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'link.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  SystemChrome.setEnabledSystemUIMode(SystemUiMode.immersiveSticky);
  runApp(MaterialApp(
    debugShowCheckedModeBanner: false,
    theme: ThemeData.dark(),
    home: const ConnectPage(),
  ));
}

class ConnectPage extends StatefulWidget {
  const ConnectPage({super.key});
  @override
  State<ConnectPage> createState() => _ConnectPageState();
}

class _ConnectPageState extends State<ConnectPage> {
  final _ip = TextEditingController();
  String? _error;

  @override
  void initState() {
    super.initState();
    SharedPreferences.getInstance().then((p) => _ip.text = p.getString('host') ?? '');
  }

  Future<void> _connect() async {
    final parts = _ip.text.trim().split(':');
    final addr = InternetAddress.tryParse(parts[0]);
    final port = parts.length > 1 ? int.tryParse(parts[1]) : hostPort;
    if (addr == null || port == null || parts.length > 2) {
      return setState(() => _error = 'Enter the host IPv4 address, e.g. 192.168.1.20 or 192.168.1.20:7777');
    }
    (await SharedPreferences.getInstance()).setString('host', _ip.text.trim());
    if (!mounted) return;
    Navigator.of(context).push(MaterialPageRoute(builder: (_) => ControllerPage(host: addr, port: port)));
  }

  @override
  Widget build(BuildContext context) => Scaffold(
        body: Center(
          child: SizedBox(
            width: 360,
            child: Column(mainAxisSize: MainAxisSize.min, children: [
              TextField(
                controller: _ip,
                keyboardType: TextInputType.text, // a number pad has no ":" for ip:port
                decoration: InputDecoration(labelText: 'Host IP[:port], default port $hostPort', errorText: _error),
                onSubmitted: (_) => _connect(),
              ),
              const SizedBox(height: 16),
              FilledButton(onPressed: _connect, child: const Text('Connect')),
            ]),
          ),
        ),
      );
}

// ---------- layout ----------

const ltBit = 1 << 16, rtBit = 1 << 17; // not real XInput bits: become analog triggers

class Btn {
  Btn(this.label, this.mask, this.c, this.r);
  final String label;
  final int mask;
  final Offset c;
  final double r;
}

class Layout {
  Layout(Size s) {
    final w = s.width, h = s.height;
    stickR = 0.16 * h;
    final abxy = Offset(w - 0.28 * h, 0.62 * h), d = 0.16 * h, br = 0.085 * h;
    final dpad = Offset(0.38 * w, 0.70 * h), dd = 0.12 * h, dr = 0.065 * h;
    final top = 0.12 * h, sr = 0.09 * h;
    buttons = [
      Btn('Y', 0x8000, abxy + Offset(0, -d), br),
      Btn('A', 0x1000, abxy + Offset(0, d), br),
      Btn('X', 0x4000, abxy + Offset(-d, 0), br),
      Btn('B', 0x2000, abxy + Offset(d, 0), br),
      Btn('▲', 0x0001, dpad + Offset(0, -dd), dr),
      Btn('▼', 0x0002, dpad + Offset(0, dd), dr),
      Btn('◀', 0x0004, dpad + Offset(-dd, 0), dr),
      Btn('▶', 0x0008, dpad + Offset(dd, 0), dr),
      Btn('LT', ltBit, Offset(0.12 * h, top), sr),
      Btn('LB', 0x0100, Offset(0.36 * h, top), sr),
      Btn('RB', 0x0200, Offset(w - 0.36 * h, top), sr),
      Btn('RT', rtBit, Offset(w - 0.12 * h, top), sr),
      Btn('⧉', 0x0020, Offset(w / 2 - 0.14 * h, top), 0.06 * h), // Back
      Btn('☰', 0x0010, Offset(w / 2 + 0.14 * h, top), 0.06 * h), // Start
    ];
    leftZone = Rect.fromLTRB(0, 0.25 * h, 0.30 * w, h);
    rightZone = Rect.fromLTRB(0.48 * w, 0.40 * h, w - 0.52 * h, h);
  }

  late final List<Btn> buttons;
  late final Rect leftZone, rightZone;
  late final double stickR;

  Btn? hit(Offset p) {
    for (final b in buttons) {
      if ((p - b.c).distance <= b.r * 1.15) return b; // a little slop around each button
    }
    return null;
  }
}

class _Touch {
  _Touch({this.btn, this.stick, required this.origin}) : pos = origin;
  Btn? btn;
  final int? stick; // 0 = left, 1 = right
  final Offset origin;
  Offset pos;
}

// ---------- controller ----------

class ControllerPage extends StatefulWidget {
  const ControllerPage({super.key, required this.host, required this.port});
  final InternetAddress host;
  final int port;
  @override
  State<ControllerPage> createState() => _ControllerPageState();
}

const _video = MethodChannel('gameremote/video');
// Input is sent from Kotlin (InputLink.kt, before Flutter sees the touch). --dart-define=FLUTTER_INPUT=true sends it
// from Dart instead (lib/link.dart), for A/B. Either way Flutter draws the pad.
const _kotlinInput = !bool.fromEnvironment('FLUTTER_INPUT');

class _ControllerPageState extends State<ControllerPage> {
  late final Link _link = _kotlinInput ? Link(widget.host, widget.port) : (Link(widget.host, widget.port)..start());
  final _touches = <int, _Touch>{};
  final _next = PadState();
  Layout? _layout;
  String _stats = 'connecting…';
  String _videoStats = '';
  late final Timer _statsTimer;

  @override
  void initState() {
    super.initState();
    // Video is decoded natively (Kotlin) onto a surface behind this transparent page.
    _video.invokeMethod('start', {'host': widget.host.address, 'port': widget.port, 'kotlinInput': _kotlinInput});
    _statsTimer = Timer.periodic(const Duration(milliseconds: 500), (_) async {
      final v = await _video.invokeMethod<String>('stats') ?? '';
      if (!mounted) return;
      setState(() {
        _stats = _kotlinInput ? '' : _link.takeStats(); // Kotlin's input line comes with the video stats
        _videoStats = v;
      });
    });
  }

  @override
  void dispose() {
    _statsTimer.cancel();
    _video.invokeMethod('stop');
    _link.close();
    super.dispose();
  }

  void _down(PointerDownEvent e) {
    final l = _layout!, p = e.localPosition;
    final b = l.hit(p);
    if (b != null) {
      _touches[e.pointer] = _Touch(btn: b, origin: p);
    } else if (l.leftZone.contains(p)) {
      _touches[e.pointer] = _Touch(stick: 0, origin: p); // floating stick: centre where the thumb lands
    } else if (l.rightZone.contains(p)) {
      _touches[e.pointer] = _Touch(stick: 1, origin: p);
    } else {
      return;
    }
    _update(e);
  }

  void _move(PointerMoveEvent e) {
    final t = _touches[e.pointer];
    if (t == null) return;
    t.pos = e.localPosition;
    if (t.stick == null) t.btn = _layout!.hit(t.pos); // slide between buttons
    _update(e);
  }

  void _up(PointerEvent e) {
    if (_touches.remove(e.pointer) != null) _update(e);
  }

  void _update(PointerEvent e) {
    final s = _next
      ..buttons = 0
      ..lx = 0
      ..ly = 0
      ..rx = 0
      ..ry = 0
      ..lt = 0
      ..rt = 0;
    for (final t in _touches.values) {
      final m = t.btn?.mask ?? 0;
      if (m == ltBit) {
        s.lt = 255;
      } else if (m == rtBit) {
        s.rt = 255;
      } else {
        s.buttons |= m;
      }
      if (t.stick != null) {
        var v = (t.pos - t.origin) / _layout!.stickR;
        if (v.distance > 1) v = v / v.distance;
        final x = (v.dx * 32767).round(), y = (-v.dy * 32767).round();
        if (t.stick == 0) {
          s.lx = x;
          s.ly = y;
        } else {
          s.rx = x;
          s.ry = y;
        }
      }
    }
    if (s.sameAs(_link.pad)) return;
    s.touchUs = e.timeStamp.inMicroseconds;
    _link.pad.copyFrom(s);
    _link.sendNow(); // send before repainting: the network is the hot path, pixels are not
    setState(() {});
  }

  @override
  Widget build(BuildContext context) => Scaffold(
        backgroundColor: Colors.transparent,
        body: LayoutBuilder(builder: (context, box) {
          _layout = Layout(box.biggest);
          return Stack(children: [
            Listener(
              behavior: HitTestBehavior.opaque,
              onPointerDown: _down,
              onPointerMove: _move,
              onPointerUp: _up,
              onPointerCancel: _up,
              child: CustomPaint(size: box.biggest, painter: _PadPainter(_layout!, _touches.values.toList())),
            ),
            Positioned(
              top: 0.24 * box.maxHeight,
              left: 0,
              right: 0,
              child: IgnorePointer(
                child: Text(_stats.isEmpty ? _videoStats : '$_stats\n$_videoStats',
                    textAlign: TextAlign.center,
                    style: const TextStyle(fontSize: 11, color: Colors.white54, fontFeatures: [FontFeature.tabularFigures()])),
              ),
            ),
            Positioned(
              top: 4,
              left: box.maxWidth / 2 - 20,
              child: IconButton(
                icon: const Icon(Icons.settings, color: Colors.white38, size: 20),
                onPressed: () => Navigator.of(context).pop(),
              ),
            ),
          ]);
        }),
      );
}

class _PadPainter extends CustomPainter {
  _PadPainter(this.l, this.touches);
  final Layout l;
  final List<_Touch> touches;

  @override
  void paint(Canvas c, Size s) {
    final pressed = {for (final t in touches) t.btn};
    final line = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = 2
      ..color = Colors.white30;
    final fill = Paint()..color = Colors.white38;
    final zone = Paint()..color = Colors.white.withValues(alpha: 0.03);
    c.drawRRect(RRect.fromRectAndRadius(l.leftZone, const Radius.circular(24)), zone);
    c.drawRRect(RRect.fromRectAndRadius(l.rightZone, const Radius.circular(24)), zone);

    for (final b in l.buttons) {
      c.drawCircle(b.c, b.r, pressed.contains(b) ? fill : line);
      final tp = TextPainter(
        text: TextSpan(text: b.label, style: TextStyle(color: Colors.white70, fontSize: b.r * 0.7)),
        textDirection: TextDirection.ltr,
      )..layout();
      tp.paint(c, b.c - Offset(tp.width / 2, tp.height / 2));
    }

    for (final t in touches.where((t) => t.stick != null)) {
      c.drawCircle(t.origin, l.stickR, line);
      var v = t.pos - t.origin;
      v = v.distance > l.stickR ? v / v.distance * l.stickR : v;
      c.drawCircle(t.origin + v, l.stickR * 0.4, fill);
    }
  }

  @override
  bool shouldRepaint(_PadPainter old) => true;
}

