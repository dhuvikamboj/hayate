import 'dart:async';
import 'dart:io';
import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'discover.dart';
import 'link.dart';
import 'scan_page.dart';
import 'settings.dart';
import 'settings_page.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  SystemChrome.setEnabledSystemUIMode(SystemUiMode.immersiveSticky);
  runApp(
    MaterialApp(
      debugShowCheckedModeBanner: false,
      theme: ThemeData.dark(),
      home: const ConnectPage(),
    ),
  );
}

class ConnectPage extends StatefulWidget {
  const ConnectPage({super.key});
  @override
  State<ConnectPage> createState() => _ConnectPageState();
}

class _ConnectPageState extends State<ConnectPage> {
  final _ip = TextEditingController();
  final _pin = TextEditingController();
  Settings _s = Settings();
  String? _error;
  bool _loaded = false;
  final _found = <Found>[];
  bool _scanning = false;

  @override
  void initState() {
    super.initState();
    Settings.load().then(
      (s) => setState(() {
        _s = s;
        _loaded = true;
        if (s.hosts.isNotEmpty) _fill(s.hosts.first);
      }),
    );
    _scan();
  }

  void _fill(String host) {
    _ip.text = host;
    _pin.text = _s.pins[host] ?? '';
  }

  Future<void> _scan() async {
    setState(() {
      _found.clear();
      _scanning = true;
    });
    try {
      await scan((f) => mounted ? setState(() => _found.add(f)) : null);
    } catch (_) {} // no network / no permission: the list just stays empty
    if (mounted) setState(() => _scanning = false);
  }

  /// gameremote://pair?h=<ip:port>&c=<code> from the host window's QR: fill both fields and connect.
  Future<void> _scanQr() async {
    final raw = await Navigator.of(
      context,
    ).push<String>(MaterialPageRoute(builder: (_) => const ScanPage()));
    if (raw == null || !mounted) return;
    final q = Uri.tryParse(raw)?.queryParameters;
    final host = q?['h'], code = q?['c'];
    if (host == null || code == null) {
      return setState(() => _error = 'That QR code is not from Hayate');
    }
    _ip.text = host;
    _pin.text = code;
    await _connect();
  }

  Future<void> _connect([String? text]) async {
    if (text != null) _fill(text);
    final t = _ip.text.trim();
    final parts = t.split(':');
    final addr = InternetAddress.tryParse(parts[0]);
    final port = parts.length > 1 ? int.tryParse(parts[1]) : hostPort;
    if (addr == null || port == null || parts.length > 2) {
      return setState(
        () => _error =
            'Enter the host IPv4 address, e.g. 192.168.1.20 or 192.168.1.20:7777',
      );
    }
    setState(() => _error = null);
    _s.remember(t);
    _s.pins[t] = _pin.text.trim();
    await _s.save();
    if (!mounted) return;
    await Navigator.of(context).push(
      MaterialPageRoute(
        builder: (_) => ControllerPage(
          host: addr,
          port: port,
          settings: _s,
          pin: _pin.text.trim(),
        ),
      ),
    );
    if (mounted) setState(() {}); // recents order may have changed
  }

  @override
  Widget build(BuildContext context) {
    final field = TextField(
      controller: _ip,
      keyboardType: TextInputType.text, // a number pad has no ":" for ip:port
      decoration: InputDecoration(
        labelText: 'Host IP[:port]',
        helperText: 'default port $hostPort',
        errorText: _error,
        border: const OutlineInputBorder(),
        prefixIcon: const Icon(Icons.computer),
      ),
      onSubmitted: (_) => _connect(),
    );
    final connect = FilledButton.icon(
      onPressed: _connect,
      icon: const Icon(Icons.sports_esports),
      label: const Text('Connect'),
      style: FilledButton.styleFrom(minimumSize: const Size.fromHeight(52)),
    );
    final recents = ListView(
      children: [
        Row(
          children: [
            const Expanded(
              child: Text(
                'On this network',
                style: TextStyle(color: Colors.white54),
              ),
            ),
            if (_scanning)
              const SizedBox(
                width: 16,
                height: 16,
                child: CircularProgressIndicator(strokeWidth: 2),
              )
            else
              IconButton(
                icon: const Icon(Icons.refresh, size: 20),
                onPressed: _scan,
              ),
          ],
        ),
        if (!_scanning && _found.isEmpty)
          const Padding(
            padding: EdgeInsets.symmetric(vertical: 8),
            child: Text(
              'No host answered. Is the server running on this WiFi?',
              style: TextStyle(color: Colors.white30),
            ),
          ),
        for (final f in _found)
          Card(
            color: const Color(0xFF1E2A44),
            child: ListTile(
              leading: const Icon(
                Icons.wifi_tethering,
                color: Colors.lightBlueAccent,
              ),
              title: Text(f.name),
              subtitle: Text(f.hostPort),
              onTap: () => _connect(f.hostPort),
            ),
          ),
        const Padding(
          padding: EdgeInsets.only(top: 12, bottom: 8),
          child: Text('Recent hosts', style: TextStyle(color: Colors.white54)),
        ),
        if (_loaded && _s.hosts.isEmpty)
          const Text('None yet', style: TextStyle(color: Colors.white30)),
        for (final h in _s.hosts)
          Card(
            color: const Color(0xFF1E2330),
            child: ListTile(
              leading: const Icon(Icons.history, color: Colors.white54),
              title: Text(h),
              onTap: () => _connect(h),
              trailing: IconButton(
                icon: const Icon(Icons.close, size: 18),
                onPressed: () {
                  setState(() => _s.hosts.remove(h));
                  _s.save();
                },
              ),
            ),
          ),
      ],
    );
    return Scaffold(
      body: Container(
        decoration: const BoxDecoration(
          gradient: LinearGradient(
            begin: Alignment.topLeft,
            end: Alignment.bottomRight,
            colors: [Color(0xFF12151D), Color(0xFF1B2440)],
          ),
        ),
        child: SafeArea(
          child: Padding(
            padding: const EdgeInsets.all(24),
            child: Row(
              children: [
                Expanded(
                  child: Column(
                    mainAxisAlignment: MainAxisAlignment.center,
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      Row(
                        children: [
                          const Expanded(
                            child: Text(
                              'Hayate',
                              style: TextStyle(
                                fontSize: 30,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                          ),
                          IconButton(
                            tooltip: 'Settings',
                            icon: const Icon(Icons.settings),
                            onPressed: () => Navigator.of(context).push(
                              MaterialPageRoute(
                                builder: (_) => SettingsPage(_s),
                              ),
                            ),
                          ),
                        ],
                      ),
                      const Text(
                        'Phone gamepad + low-latency stream',
                        style: TextStyle(color: Colors.white54),
                      ),
                      const SizedBox(height: 24),
                      field,
                      const SizedBox(height: 12),
                      TextField(
                        controller: _pin,
                        keyboardType: TextInputType
                            .visiblePassword, // letters + digits, no suggestions
                        textCapitalization: TextCapitalization.characters,
                        decoration: const InputDecoration(
                          labelText: 'Pairing code',
                          helperText:
                              'shown by the server at start (XXXX-XXXX-XXXX-XXXX); blank if auth is off',
                          border: OutlineInputBorder(),
                          prefixIcon: Icon(Icons.lock_outline),
                        ),
                        onSubmitted: (_) => _connect(),
                      ),
                      const SizedBox(height: 16),
                      Row(
                        children: [
                          Expanded(child: connect),
                          const SizedBox(width: 8),
                          OutlinedButton.icon(
                            onPressed: _scanQr,
                            icon: const Icon(Icons.qr_code_scanner),
                            label: const Text('Scan QR'),
                            style: OutlinedButton.styleFrom(
                              minimumSize: const Size(0, 52),
                            ),
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
                const SizedBox(width: 32),
                Expanded(child: recents),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

// ---------- layout ----------

class Btn {
  Btn(this.label, this.mask, this.c, this.r);
  final String label;
  final int mask;
  final Offset c;
  final double r;
}

class Layout {
  Layout(Size s, [double stickScale = 1]) {
    final w = s.width, h = s.height;
    stickR =
        0.16 *
        h *
        stickScale; // ring radius = thumb travel (Kotlin: stickR * stickScale, same product)
    leftC = Offset(0.36 * h, 0.68 * h);
    rightC = Offset(0.60 * w, 0.70 * h);
    final abxy = Offset(w - 0.28 * h, 0.62 * h), d = 0.16 * h, br = 0.085 * h;
    final dpad = Offset(0.38 * w, 0.70 * h), dd = 0.12 * h, dr = 0.065 * h;
    final top = 0.12 * h;
    buttons = [
      Btn('Y', 0x8000, abxy + Offset(0, -d), br),
      Btn('A', 0x1000, abxy + Offset(0, d), br),
      Btn('X', 0x4000, abxy + Offset(-d, 0), br),
      Btn('B', 0x2000, abxy + Offset(d, 0), br),
      Btn('UP', 0x0001, dpad + Offset(0, -dd), dr),
      Btn('DOWN', 0x0002, dpad + Offset(0, dd), dr),
      Btn('LEFT', 0x0004, dpad + Offset(-dd, 0), dr),
      Btn('RIGHT', 0x0008, dpad + Offset(dd, 0), dr),
      Btn('LB', 0x0100, Offset(0.36 * h, top), 0.09 * h),
      Btn('RB', 0x0200, Offset(w - 0.36 * h, top), 0.09 * h),
      Btn('BACK', 0x0020, Offset(w / 2 - 0.14 * h, top), 0.06 * h), // Back
      Btn('START', 0x0010, Offset(w / 2 + 0.14 * h, top), 0.06 * h), // Start
      Btn('GUIDE', 0x0400, Offset(w / 2, 0.30 * h), 0.05 * h), // Xbox button
      Btn(
        'L3',
        0x0040,
        leftC + Offset(0, -0.25 * h),
        0.045 * h,
      ), // stick clicks
      Btn('R3', 0x0080, rightC + Offset(0, -0.25 * h), 0.045 * h),
    ];
    trigL = Rect.fromLTRB(0.03 * h, 0, 0.21 * h, 0.36 * h);
    trigR = Rect.fromLTRB(w - 0.21 * h, 0, w - 0.03 * h, 0.36 * h);
  }

  late final List<Btn> buttons;
  late final Rect trigL,
      trigR; // analog triggers: how far down the finger is = how far pulled
  late final Offset leftC, rightC; // fixed stick centres
  late final double stickR;

  Btn? hit(Offset p) {
    for (final b in buttons) {
      if ((p - b.c).distance <= b.r * 1.15)
        return b; // a little slop around each button
    }
    return null;
  }

  /// 0 = left stick, 1 = right stick, null = not on a stick (touch may start up to 1.5 rings away)
  int? stickAt(Offset p) {
    if ((p - leftC).distance <= stickR * 1.5) return 0;
    if ((p - rightC).distance <= stickR * 1.5) return 1;
    return null;
  }

  /// 0..255; the bottom 15% of the trigger is full pull. Same formula as InputLink.kt.
  static int trigValue(Rect r, double y) =>
      (((y - r.top) / (r.height * 0.85)).clamp(0.0, 1.0) * 255).round();
}

class _Touch {
  _Touch({this.btn, this.stick, this.trig, required this.origin})
    : pos = origin;
  Btn? btn;
  final int? stick; // 0 = left, 1 = right (origin = the stick's fixed centre)
  final int? trig; // 0 = LT, 1 = RT
  final Offset origin;
  Offset pos;
}

// ---------- controller ----------

class ControllerPage extends StatefulWidget {
  const ControllerPage({
    super.key,
    required this.host,
    required this.port,
    required this.settings,
    required this.pin,
  });
  final String pin;
  final Settings settings;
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
  late final Link _link = _kotlinInput
      ? Link(widget.host, widget.port)
      : (Link(widget.host, widget.port)..start());
  final _touches = <int, _Touch>{};
  final _next = PadState();
  Layout? _layout;
  String _stats = 'connecting…';
  String _videoStats = '';
  late final Timer _statsTimer;
  bool _menu = false;
  Settings get _cfg => widget.settings;

  @override
  void initState() {
    super.initState();
    // Video is decoded natively (Kotlin) onto a surface behind this transparent page.
    _video
        .invokeMethod('start', {
          'host': widget.host.address,
          'port': widget.port,
          'kotlinInput': _kotlinInput,
          'pin': widget.pin,
        })
        .then((_) => _push());
    _statsTimer = Timer.periodic(const Duration(milliseconds: 500), (_) async {
      final v = await _video.invokeMethod<String>('stats') ?? '';
      if (!mounted) return;
      setState(() {
        _stats = _kotlinInput
            ? ''
            : _link
                  .takeStats(); // Kotlin's input line comes with the video stats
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

  // Tell Kotlin (which reads the touches) the settings that change how they map; enabled=false while the menu is up.
  void _push() => _video.invokeMethod('settings', {
    'deadzone': _cfg.deadzone,
    'stickScale': _cfg.stickSize,
    'enabled': !_menu,
    'gyroMode': _cfg.gyroMode,
    'gyroSens': _cfg.gyroSens,
    'maxKbps': _cfg.maxMbps * 1000,
    'minKbps': _cfg.minMbps * 1000,
    'adaptive': _cfg.adaptive,
    'audio': _cfg.audio,
    'video': _cfg.video,
    'width': _cfg.width,
    'ltr': _cfg.ltr,
    'nack': _cfg.nack,
    'giveUpMs': _cfg.giveUpMs,
    'lowLatency': _cfg.lowLatency,
    'audioExtraMs': _cfg.audioExtraMs,
    'keepAwake': _cfg.keepAwake,
    'rumble': _cfg.rumble,
    'rumbleStrength': _cfg.rumbleStrength,
  });

  void _setMenu(bool open) {
    setState(() => _menu = open);
    if (open) {
      _touches.clear();
      _update(null);
    } else {
      _cfg.save();
    }
    _push();
  }

  void _down(PointerDownEvent e) {
    if (_menu) return;
    final l = _layout!, p = e.localPosition;
    final b = l.hit(p);
    final trig = b != null
        ? null
        : l.trigL.contains(p)
        ? 0
        : l.trigR.contains(p)
        ? 1
        : null;
    final stick = (b != null || trig != null) ? null : l.stickAt(p);
    if (b == null && trig == null && stick == null) return;
    _touches[e.pointer] = _Touch(
      btn: b,
      trig: trig,
      stick: stick,
      origin: stick == null ? p : (stick == 0 ? l.leftC : l.rightC),
    )..pos = p; // a stick's ring is fixed, but the finger starts where it landed
    _update(e);
    if (b != null && _cfg.haptics)
      _video.invokeMethod('haptic', {
        'ms': _cfg.hapticMs,
        'amp': _cfg.hapticAmp,
      });
  }

  void _move(PointerMoveEvent e) {
    if (_menu) return;
    final t = _touches[e.pointer];
    if (t == null) return;
    t.pos = e.localPosition;
    if (t.stick == null && t.trig == null)
      t.btn = _layout!.hit(t.pos); // slide between buttons
    _update(e);
  }

  void _up(PointerEvent e) {
    if (_touches.remove(e.pointer) != null) _update(e);
  }

  void _update(PointerEvent? e) {
    final s = _next
      ..buttons = 0
      ..lx = 0
      ..ly = 0
      ..rx = 0
      ..ry = 0
      ..lt = 0
      ..rt = 0;
    for (final t in _touches.values) {
      s.buttons |= t.btn?.mask ?? 0;
      if (t.trig != null) {
        final l = _layout!;
        if (t.trig == 0) {
          s.lt = math.max(s.lt, Layout.trigValue(l.trigL, t.pos.dy));
        } else {
          s.rt = math.max(s.rt, Layout.trigValue(l.trigR, t.pos.dy));
        }
      }
      if (t.stick != null) {
        var v = (t.pos - t.origin) / _layout!.stickR;
        if (v.distance > 1) v = v / v.distance;
        final dz = _cfg.deadzone, d = v.distance;
        if (dz > 0 && d > 0)
          v =
              v *
              ((d <= dz ? 0 : (d - dz) / (1 - dz)) /
                  d); // same radial dead zone as InputLink.kt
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
    s.touchUs = e?.timeStamp.inMicroseconds ?? 0;
    _link.pad.copyFrom(s);
    _link
        .sendNow(); // send before repainting: the network is the hot path, pixels are not
    setState(() {});
  }

  Widget _menuPanel(BoxConstraints box) {
    Widget slider(
      String label,
      double v,
      double min,
      double max,
      void Function(double) set,
      String Function(double) show,
    ) => Row(
      children: [
        SizedBox(width: 92, child: Text(label)),
        Expanded(
          child: Slider(
            value: v,
            min: min,
            max: max,
            onChanged: (x) => setState(() => set(x)),
            onChangeEnd: (_) => _push(),
          ),
        ),
        SizedBox(width: 42, child: Text(show(v), textAlign: TextAlign.end)),
      ],
    );
    return Positioned.fill(
      child: GestureDetector(
        onTap: () => _setMenu(false), // tap outside closes
        child: Container(
          color: Colors.black54,
          alignment: Alignment.center,
          child: GestureDetector(
            onTap: () {},
            child: Container(
              width: 420,
              constraints: BoxConstraints(maxHeight: box.maxHeight - 16),
              padding: const EdgeInsets.all(16),
              decoration: BoxDecoration(
                color: const Color(0xFF1E2330),
                borderRadius: BorderRadius.circular(16),
              ),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Row(
                    children: [
                      const Text(
                        'Settings',
                        style: TextStyle(
                          fontSize: 18,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      const Spacer(),
                      Text(
                        '${widget.host.address}:${widget.port}',
                        style: const TextStyle(color: Colors.white54),
                      ),
                    ],
                  ),
                  const SizedBox(height: 8),
                  Row(
                    children: [
                      Expanded(
                        child: OutlinedButton(
                          onPressed: () => _setMenu(false),
                          child: const Text('Resume'),
                        ),
                      ),
                      const SizedBox(width: 12),
                      Expanded(
                        child: FilledButton(
                          style: FilledButton.styleFrom(
                            backgroundColor: Colors.red.shade700,
                          ),
                          onPressed: () {
                            _cfg.save();
                            Navigator.of(context).pop();
                          },
                          child: const Text('Disconnect'),
                        ),
                      ),
                    ],
                  ),
                  Flexible(
                    child: SingleChildScrollView(
                      child: Column(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          SwitchListTile(
                            dense: true,
                            title: const Text('Video'),
                            value: _cfg.video,
                            onChanged: (v) {
                              setState(() => _cfg.video = v);
                              _push();
                            },
                          ),
                          SwitchListTile(
                            dense: true,
                            title: const Text('Sound'),
                            value: _cfg.audio,
                            onChanged: (v) {
                              setState(() => _cfg.audio = v);
                              _push();
                            },
                          ),
                          SwitchListTile(
                            dense: true,
                            title: const Text('Auto quality'),
                            value: _cfg.adaptive,
                            onChanged: (v) {
                              setState(() => _cfg.adaptive = v);
                              _push();
                            },
                          ),
                          SwitchListTile(
                            dense: true,
                            title: const Text('Show speed info'),
                            value: _cfg.showStats,
                            onChanged: (v) =>
                                setState(() => _cfg.showStats = v),
                          ),
                          SwitchListTile(
                            dense: true,
                            title: const Text('Vibration'),
                            value: _cfg.haptics,
                            onChanged: (v) => setState(() => _cfg.haptics = v),
                          ),
                          slider(
                            'Pad opacity',
                            _cfg.opacity,
                            0.3,
                            1,
                            (x) => _cfg.opacity = x,
                            (x) => '${(x * 100).round()}%',
                          ),
                          slider(
                            'Stick size',
                            _cfg.stickSize,
                            0.6,
                            1.4,
                            (x) => _cfg.stickSize = x,
                            (x) => '${(x * 100).round()}%',
                          ),
                          slider(
                            'Dead zone',
                            _cfg.deadzone,
                            0,
                            0.4,
                            (x) => _cfg.deadzone = x,
                            (x) => '${(x * 100).round()}%',
                          ),
                          Row(
                            children: [
                              const SizedBox(
                                width: 92,
                                child: Text('Tilt to aim'),
                              ),
                              Expanded(
                                child: SegmentedButton<int>(
                                  showSelectedIcon: false,
                                  segments: const [
                                    ButtonSegment(value: 0, label: Text('Off')),
                                    ButtonSegment(
                                      value: 1,
                                      label: Text('Always'),
                                    ),
                                    ButtonSegment(
                                      value: 2,
                                      label: Text('Holding LT'),
                                    ),
                                  ],
                                  selected: {_cfg.gyroMode},
                                  onSelectionChanged: (v) {
                                    setState(() => _cfg.gyroMode = v.first);
                                    _push();
                                  },
                                ),
                              ),
                            ],
                          ),
                          if (_cfg.gyroMode != 0)
                            slider(
                              'Tilt sens',
                              _cfg.gyroSens,
                              0.3,
                              3,
                              (x) => _cfg.gyroSens = x,
                              (x) => '${x.toStringAsFixed(1)}x',
                            ),
                        ],
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) => Scaffold(
    backgroundColor: Colors.transparent,
    body: LayoutBuilder(
      builder: (context, box) {
        _layout = Layout(box.biggest, _cfg.stickSize);
        return Stack(
          children: [
            Listener(
              behavior: HitTestBehavior.opaque,
              onPointerDown: _down,
              onPointerMove: _move,
              onPointerUp: _up,
              onPointerCancel: _up,
              child: CustomPaint(
                size: box.biggest,
                painter: _PadPainter(
                  _layout!,
                  _touches.values.toList(),
                  _cfg.opacity,
                ),
              ),
            ),
            if (_cfg.showStats)
              Positioned(
                top: 0.24 * box.maxHeight,
                left: 0,
                right: 0,
                child: IgnorePointer(
                  child: Text(
                    _stats.isEmpty ? _videoStats : '$_stats\n$_videoStats',
                    textAlign: TextAlign.center,
                    style: const TextStyle(
                      fontSize: 11,
                      color: Colors.white54,
                      fontFeatures: [FontFeature.tabularFigures()],
                    ),
                  ),
                ),
              ),
            Positioned(
              top: 4,
              left: box.maxWidth / 2 - 20,
              child: IconButton(
                icon: const Icon(Icons.tune, color: Colors.white54, size: 22),
                onPressed: () => _setMenu(true),
              ),
            ),
            if (_videoStats.startsWith('auth: ') || _stats.startsWith('auth: '))
              Positioned.fill(
                child: Container(
                  color: Colors.black87,
                  alignment: Alignment.center,
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Text(
                        (_videoStats.startsWith('auth: ')
                                        ? _videoStats
                                        : _stats)
                                    .split('\n')
                                    .first
                                    .substring(6) ==
                                'wrong code'
                            ? 'Wrong pairing code'
                            : 'This host needs a pairing code',
                        style: const TextStyle(
                          fontSize: 22,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      const SizedBox(height: 8),
                      const Text(
                        'Go back and enter the pairing code the server printed.',
                        style: TextStyle(color: Colors.white70),
                      ),
                      const SizedBox(height: 16),
                      FilledButton(
                        onPressed: () => Navigator.of(context).pop(),
                        child: const Text('Back'),
                      ),
                    ],
                  ),
                ),
              ),
            if (_menu) _menuPanel(box),
          ],
        );
      },
    ),
  );
}

class _PadPainter extends CustomPainter {
  _PadPainter(this.l, this.touches, this.opacity);
  final Layout l;
  final List<_Touch> touches;
  final double opacity;

  static const _face = {
    'A': Color(0xFF4CAF50),
    'B': Color(0xFFE53935),
    'X': Color(0xFF1E88E5),
    'Y': Color(0xFFFFB300),
  };

  @override
  void paint(Canvas c, Size s) {
    final pressed = {for (final t in touches) t.btn};
    Color a(Color x, double k) =>
        x.withValues(alpha: (k * opacity).clamp(0, 1));
    // analog triggers: a pill that fills from the top as the finger pulls down
    for (final i in [0, 1]) {
      final r = i == 0 ? l.trigL : l.trigR;
      var v = 0;
      for (final t in touches.where((t) => t.trig == i)) {
        v = math.max(v, Layout.trigValue(r, t.pos.dy));
      }
      final pill = RRect.fromRectAndRadius(r, Radius.circular(r.width / 2));
      c.drawRRect(pill, Paint()..color = a(Colors.white, 0.08));
      if (v > 0) {
        c.save();
        c.clipRRect(pill);
        c.drawRect(
          Rect.fromLTRB(
            r.left,
            r.top,
            r.right,
            r.top + r.height * 0.85 * v / 255,
          ),
          Paint()..color = a(Colors.white, 0.35),
        );
        c.restore();
      }
      c.drawRRect(
        pill,
        Paint()
          ..style = PaintingStyle.stroke
          ..strokeWidth = v > 0 ? 3 : 2
          ..color = a(Colors.white, v > 0 ? 1.0 : 0.6),
      );
      final tp = TextPainter(
        text: TextSpan(
          text: i == 0 ? 'LT' : 'RT',
          style: TextStyle(
            color: a(Colors.white, 0.85),
            fontSize: r.width * 0.3,
            fontWeight: FontWeight.w600,
          ),
        ),
        textDirection: TextDirection.ltr,
      )..layout();
      tp.paint(c, Offset(r.center.dx - tp.width / 2, r.top + r.width * 0.25));
    }

    // fixed sticks: a ring that stays put, the knob follows the thumb
    for (final i in [0, 1]) {
      final centre = i == 0 ? l.leftC : l.rightC;
      c.drawCircle(centre, l.stickR, Paint()..color = a(Colors.white, 0.07));
      c.drawCircle(
        centre,
        l.stickR,
        Paint()
          ..style = PaintingStyle.stroke
          ..strokeWidth = 2
          ..color = a(Colors.white, 0.4),
      );
      var v = Offset.zero;
      for (final t in touches.where((t) => t.stick == i)) {
        v = t.pos - t.origin;
        v = v.distance > l.stickR ? v / v.distance * l.stickR : v;
      }
      final thumb = centre + v, tr = l.stickR * 0.4;
      c.drawCircle(
        thumb,
        tr,
        Paint()
          ..shader = RadialGradient(
            colors: [a(Colors.white, 0.75), a(Colors.white, 0.35)],
          ).createShader(Rect.fromCircle(center: thumb, radius: tr)),
      );
    }

    for (final b in l.buttons) {
      final down = pressed.contains(b);
      final base = _face[b.label] ?? Colors.white;
      final r = down ? b.r * 0.94 : b.r; // slight shrink while held
      c.drawCircle(b.c, r, Paint()..color = a(base, down ? 0.55 : 0.16));
      c.drawCircle(
        b.c,
        r,
        Paint()
          ..style = PaintingStyle.stroke
          ..strokeWidth = down ? 3 : 2
          ..color = a(base, down ? 1.0 : 0.6),
      );
      final ink = a(Colors.white, down ? 1.0 : 0.8);
      final k = b.r * 0.45;
      final stroke = Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = b.r * 0.12
        ..strokeJoin = StrokeJoin.round
        ..color = ink;
      switch (b.label) {
        case 'UP' ||
            'DOWN' ||
            'LEFT' ||
            'RIGHT': // drawn arrow head, not a glyph
          final d = switch (b.label) {
            'UP' => const Offset(0, -1),
            'DOWN' => const Offset(0, 1),
            'LEFT' => const Offset(-1, 0),
            _ => const Offset(1, 0),
          };
          final n = Offset(-d.dy, d.dx);
          c.drawPath(
            Path()
              ..moveTo(b.c.dx + d.dx * k, b.c.dy + d.dy * k)
              ..lineTo(
                b.c.dx - d.dx * k * 0.6 + n.dx * k,
                b.c.dy - d.dy * k * 0.6 + n.dy * k,
              )
              ..lineTo(
                b.c.dx - d.dx * k * 0.6 - n.dx * k,
                b.c.dy - d.dy * k * 0.6 - n.dy * k,
              )
              ..close(),
            Paint()..color = ink,
          );
        case 'BACK': // two overlapping squares
          final q = k * 0.8;
          c.drawRect(
            Rect.fromCenter(
              center: b.c + Offset(-q * 0.25, q * 0.25),
              width: q * 1.5,
              height: q * 1.5,
            ),
            stroke,
          );
          c.drawRect(
            Rect.fromCenter(
              center: b.c + Offset(q * 0.25, -q * 0.25),
              width: q * 1.5,
              height: q * 1.5,
            ),
            stroke,
          );
        case 'GUIDE': // circle with a cross, like the Xbox button
          c.drawCircle(b.c, k * 0.9, stroke);
          c.drawLine(
            b.c + Offset(-k * 0.5, -k * 0.5),
            b.c + Offset(k * 0.5, k * 0.5),
            stroke,
          );
          c.drawLine(
            b.c + Offset(k * 0.5, -k * 0.5),
            b.c + Offset(-k * 0.5, k * 0.5),
            stroke,
          );
        case 'START': // three bars
          for (final dy in [-k * 0.55, 0.0, k * 0.55]) {
            c.drawLine(
              b.c + Offset(-k * 0.8, dy),
              b.c + Offset(k * 0.8, dy),
              stroke..strokeCap = StrokeCap.round,
            );
          }
        default:
          final tp = TextPainter(
            text: TextSpan(
              text: b.label,
              style: TextStyle(
                color: ink,
                fontSize: b.r * 0.7,
                fontWeight: FontWeight.w600,
              ),
            ),
            textDirection: TextDirection.ltr,
          )..layout();
          tp.paint(c, b.c - Offset(tp.width / 2, tp.height / 2));
      }
    }
  }

  @override
  bool shouldRepaint(_PadPainter old) => true;
}
