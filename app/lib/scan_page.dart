import 'package:flutter/material.dart';
import 'package:mobile_scanner/mobile_scanner.dart';

/// Camera view that returns the first `gameremote://pair?h=<ip:port>&c=<code>` it sees (the host window shows it).
class ScanPage extends StatefulWidget {
  const ScanPage({super.key});
  @override
  State<ScanPage> createState() => _ScanPageState();
}

class _ScanPageState extends State<ScanPage> {
  bool _done = false;

  @override
  Widget build(BuildContext context) => Scaffold(
    appBar: AppBar(
      title: const Text('Scan the QR code on your computer'),
      backgroundColor: const Color(0xFF12151D),
    ),
    body: MobileScanner(
      onDetect: (capture) {
        if (_done) return;
        for (final b in capture.barcodes) {
          final raw = b.rawValue;
          if (raw != null && raw.startsWith('gameremote://pair')) {
            _done = true;
            Navigator.of(context).pop(raw);
            return;
          }
        }
      },
    ),
  );
}
