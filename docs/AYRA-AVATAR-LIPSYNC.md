# AYRA avatar lip sync

The current avatar remains a 2D AYRA portrait. No AYRA VRM with an acceptable
commercial-use license is available in this repository, so the interface uses
an original seven-shape SVG mouth set over the existing portrait instead of
shipping a third-party model. This does not provide 3D body movement.

Local Kokoro speech is paired with Rhubarb Lip Sync 1.14.0 to produce timed
mouth cues. The application maps Rhubarb's A-F and X shapes to the SVG frames;
audio amplitude continues to influence the portrait's subtle head movement.
There is no browser speech-synthesis fallback. If local TTS or Rhubarb fails,
the interface reports the error and returns to idle.

Rhubarb Lip Sync is distributed under the MIT license. Its upstream license
and bundled third-party notices are recorded in
[`../LICENSES/Rhubarb-Lip-Sync-1.14.0-LICENSE.md`](../LICENSES/Rhubarb-Lip-Sync-1.14.0-LICENSE.md).
