import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'settings.dart';

/// Full settings screen. Edits [s] in place and saves when you leave; the stream options reach the phone's
/// decoder/rate controller the next time you connect.
class SettingsPage extends StatefulWidget {
  const SettingsPage(this.s, {super.key});
  final Settings s;
  @override
  State<SettingsPage> createState() => _SettingsPageState();
}

class _SettingsPageState extends State<SettingsPage> {
  Settings get s => widget.s;

  void _preset(int max, int min, bool adaptive) => setState(() {
    s.maxMbps = max;
    s.minMbps = min;
    s.adaptive = adaptive;
  });

  Widget _head(String t) => Padding(
    padding: const EdgeInsets.fromLTRB(16, 20, 16, 4),
    child: Text(
      t.toUpperCase(),
      style: const TextStyle(
        color: Colors.white54,
        letterSpacing: 1.2,
        fontSize: 12,
      ),
    ),
  );

  Widget _switch(String title, String sub, bool v, void Function(bool) set) =>
      SwitchListTile(
        title: Text(title),
        subtitle: Text(sub, style: const TextStyle(color: Colors.white54)),
        value: v,
        onChanged: (x) => setState(() => set(x)),
      );

  Widget _slider(
    String title,
    String sub,
    double v,
    double min,
    double max,
    int div,
    void Function(double) set,
    String Function(double) show,
  ) => ListTile(
    title: Row(
      children: [
        Expanded(child: Text(title)),
        Text(show(v)),
      ],
    ),
    subtitle: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(sub, style: const TextStyle(color: Colors.white54)),
        Slider(
          value: v,
          min: min,
          max: max,
          divisions: div,
          onChanged: (x) => setState(() => set(x)),
        ),
      ],
    ),
  );

  @override
  Widget build(BuildContext context) => PopScope(
    onPopInvokedWithResult: (_, _) => s.save(),
    child: Scaffold(
      appBar: AppBar(
        title: const Text('Settings'),
        backgroundColor: const Color(0xFF12151D),
      ),
      body: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 640),
          child: ListView(
            children: [
              _head('Picture and sound'),
              Padding(
                padding: const EdgeInsets.symmetric(horizontal: 16),
                child: Wrap(
                  spacing: 8,
                  children: [
                    ActionChip(
                      label: const Text('Weak Wi-Fi'),
                      onPressed: () => _preset(8, 1, true),
                    ),
                    ActionChip(
                      label: const Text('Balanced'),
                      onPressed: () => _preset(12, 1, true),
                    ),
                    ActionChip(
                      label: const Text('Best quality'),
                      onPressed: () => _preset(40, 5, true),
                    ),
                    ActionChip(
                      label: const Text('Steady quality'),
                      onPressed: () => _preset(12, 12, false),
                    ),
                  ],
                ),
              ),
              _switch(
                'Adjust quality automatically',
                'Lowers the picture quality when the Wi-Fi is busy. Off keeps it at the best quality',
                s.adaptive,
                (v) => s.adaptive = v,
              ),
              _slider(
                'Top quality',
                'Higher is sharper but needs good Wi-Fi',
                s.maxMbps.toDouble(),
                2,
                50,
                48,
                (v) {
                  s.maxMbps = v.round();
                  if (s.minMbps > s.maxMbps) s.minMbps = s.maxMbps;
                },
                (v) => '${v.round()} Mbps',
              ),
              if (s.adaptive)
                _slider(
                  'Lowest quality',
                  'How low it may go when the Wi-Fi is bad',
                  s.minMbps.toDouble(),
                  1,
                  s.maxMbps.toDouble().clamp(2, 50),
                  (s.maxMbps.clamp(2, 50) - 1),
                  (v) => s.minMbps = v.round(),
                  (v) => '${v.round()} Mbps',
                ),
              ListTile(
                title: const Text('Picture size'),
                subtitle: Padding(
                  padding: const EdgeInsets.only(top: 8),
                  child: Wrap(
                    spacing: 8,
                    children: [
                      for (final r in const [
                        (960, '540p'),
                        (1280, '720p'),
                        (1600, '900p'),
                        (1920, '1080p'),
                        (2560, '1440p'),
                      ])
                        ChoiceChip(
                          label: Text(r.$2),
                          selected: s.width == r.$1,
                          onSelected: (_) => setState(() => s.width = r.$1),
                        ),
                    ],
                  ),
                ),
              ),
              const Padding(
                padding: EdgeInsets.symmetric(horizontal: 16),
                child: Text(
                  'Bigger is sharper but needs a faster computer and Wi-Fi, and adds a little delay. The picture pauses for a moment when you change it.',
                  style: TextStyle(color: Colors.white54, fontSize: 12),
                ),
              ),
              _switch(
                'Video',
                'Turn off to use the phone as just a controller',
                s.video,
                (v) => s.video = v,
              ),
              _switch(
                'Game sound',
                'Turn off to mute the game on the phone',
                s.audio,
                (v) => s.audio = v,
              ),
              _head('If the picture glitches'),
              _switch(
                'Fast recovery from lost data',
                'Smoother picture after a Wi-Fi hiccup. Off is slower to recover',
                s.ltr,
                (v) => s.ltr = v,
              ),
              _switch(
                'Ask for lost data again',
                'Lets the computer resend what the Wi-Fi dropped',
                s.nack,
                (v) => s.nack = v,
              ),
              _slider(
                'Wait before refreshing',
                'How long to wait for a damaged picture to fix itself before refreshing it',
                s.giveUpMs.toDouble(),
                20,
                200,
                18,
                (v) => s.giveUpMs = v.round(),
                (v) => '${v.round()} ms',
              ),
              _switch(
                'Faster picture decoding',
                'Uses the phone\'s quick mode. Takes effect next time you connect',
                s.lowLatency,
                (v) => s.lowLatency = v,
              ),
              _slider(
                'Sound smoothing',
                'More smoothing stops crackle but adds a little delay',
                s.audioExtraMs.toDouble(),
                0,
                60,
                12,
                (v) => s.audioExtraMs = v.round(),
                (v) => '+${v.round()} ms',
              ),
              _head('Controls'),
              _switch(
                'Button vibration',
                'A buzz when you press a button',
                s.haptics,
                (v) => s.haptics = v,
              ),
              _switch(
                'Game rumble',
                'The phone shakes when the game rumbles the controller (Windows PC)',
                s.rumble,
                (v) => s.rumble = v,
              ),
              _slider(
                'Rumble strength',
                'How hard the phone shakes when the game rumbles',
                s.rumbleStrength.toDouble(),
                10,
                100,
                9,
                (v) => s.rumbleStrength = v.round(),
                (v) => '${v.round()}%',
              ),
              _slider(
                'Vibration length',
                'Longer is easier to feel',
                s.hapticMs.toDouble(),
                10,
                120,
                11,
                (v) => s.hapticMs = v.round(),
                (v) => '${v.round()} ms',
              ),
              _slider(
                'Vibration strength',
                'How strong the buzz is',
                s.hapticAmp.toDouble(),
                30,
                255,
                15,
                (v) => s.hapticAmp = v.round(),
                (v) => '${(v / 255 * 100).round()}%',
              ),
              Padding(
                padding: const EdgeInsets.symmetric(horizontal: 16),
                child: Align(
                  alignment: Alignment.centerLeft,
                  child: OutlinedButton(
                    onPressed: () =>
                        const MethodChannel('gameremote/video').invokeMethod(
                          'haptic',
                          {'ms': s.hapticMs, 'amp': s.hapticAmp},
                        ),
                    child: const Text('Test vibration'),
                  ),
                ),
              ),
              _slider(
                'Button visibility',
                'Fainter buttons let you see more of the game',
                s.opacity,
                0.3,
                1,
                14,
                (v) => s.opacity = v,
                (v) => '${(v * 100).round()}%',
              ),
              _slider(
                'Stick reach',
                'How far your thumb moves the stick',
                s.stickSize,
                0.6,
                1.4,
                16,
                (v) => s.stickSize = v,
                (v) => '${(v * 100).round()}%',
              ),
              _slider(
                'Ignore small movements',
                'Stops the stick drifting when you barely touch it',
                s.deadzone,
                0,
                0.4,
                20,
                (v) => s.deadzone = v,
                (v) => '${(v * 100).round()}%',
              ),
              ListTile(
                title: const Text('Tilt to aim'),
                subtitle: Padding(
                  padding: const EdgeInsets.only(top: 8),
                  child: SegmentedButton<int>(
                    showSelectedIcon: false,
                    segments: const [
                      ButtonSegment(value: 0, label: Text('Off')),
                      ButtonSegment(value: 1, label: Text('Always')),
                      ButtonSegment(value: 2, label: Text('Holding LT')),
                    ],
                    selected: {s.gyroMode},
                    onSelectionChanged: (v) =>
                        setState(() => s.gyroMode = v.first),
                  ),
                ),
              ),
              if (s.gyroMode != 0)
                _slider(
                  'Tilt sensitivity',
                  'Higher turns faster when you tilt',
                  s.gyroSens,
                  0.3,
                  3,
                  27,
                  (v) => s.gyroSens = v,
                  (v) => '${v.toStringAsFixed(1)}x',
                ),
              _head('Display'),
              _switch(
                'Show speed info',
                'Numbers on screen about delay and quality',
                s.showStats,
                (v) => s.showStats = v,
              ),
              _switch(
                'Show player light',
                'Four dots, top right: which player the PC sees your pad as',
                s.showLed,
                (v) => s.showLed = v,
              ),
              _switch(
                'Show frame rate',
                'Just the fps, in the top left corner',
                s.showFps,
                (v) => s.showFps = v,
              ),
              _switch(
                'Keep screen on',
                'Stop the phone locking during a game',
                s.keepAwake,
                (v) => s.keepAwake = v,
              ),
              const SizedBox(height: 16),
              Padding(
                padding: const EdgeInsets.symmetric(horizontal: 16),
                child: OutlinedButton(
                  onPressed: () => setState(s.reset),
                  child: const Text('Reset to defaults'),
                ),
              ),
              const SizedBox(height: 32),
            ],
          ),
        ),
      ),
    ),
  );
}
