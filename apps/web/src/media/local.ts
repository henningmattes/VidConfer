import { ProtectedCamera, type CameraStatus } from './camera.ts';
import type { StreamInfo } from '../../../../packages/protocol/index.ts';

export interface LocalStream {
  stream: MediaStream;
  info: StreamInfo;
}
export class LocalMedia {
  readonly camera: ProtectedCamera;
  readonly streams = new Map<string, LocalStream>();
  microphoneOn = false;
  cameraOn = false;
  onChange?: () => void;
  onCameraStatus?: (status: CameraStatus) => void;
  private audio?: MediaStream;
  private microphoneId?: string;
  private cameraId?: string;
  private disposed = false;
  private microphoneGeneration = 0;
  private sharingPending = 0;
  constructor() {
    this.camera = new ProtectedCamera();
    let previousState = 'idle';
    this.camera.onStatus = (status) => {
      this.cameraOn = status.state === 'ready' || status.state === 'loading';
      this.onCameraStatus?.(status);
      if (previousState !== status.state) {
        previousState = status.state;
        this.onChange?.();
      }
    };
    this.streams.set(this.camera.stream.id, {
      stream: this.camera.stream,
      info: { id: this.camera.stream.id, kind: 'camera', label: 'Kamera', muted: true },
    });
  }
  async setCamera(on: boolean, deviceId = this.cameraId) {
    if (this.disposed) return;
    this.cameraId = deviceId;
    if (on) {
      this.cameraOn = true;
      this.onChange?.();
      try {
        await this.camera.start(deviceId);
      } catch {
        this.cameraOn = false;
      }
    } else {
      this.camera.pause();
      this.cameraOn = false;
    }
    const source = this.streams.get(this.camera.stream.id)!;
    source.info.muted = !this.cameraOn;
    this.onChange?.();
  }
  async setMicrophone(on: boolean, deviceId = this.microphoneId): Promise<void> {
    if (this.disposed) return;
    const generation = ++this.microphoneGeneration;
    const changed = deviceId !== this.microphoneId;
    this.microphoneId = deviceId;
    this.microphoneOn = on;
    this.camera.setMicrophoneOn(on);
    this.onChange?.();
    if (
      on &&
      (!this.audio || changed || this.audio.getAudioTracks().some((t) => t.readyState === 'ended'))
    ) {
      let stream: MediaStream;
      try {
        stream = await navigator.mediaDevices.getUserMedia({
          video: false,
          audio: {
            echoCancellation: true,
            noiseSuppression: true,
            autoGainControl: true,
            ...(deviceId ? { deviceId: { exact: deviceId } } : {}),
          },
        });
      } catch (error) {
        if (!this.disposed && generation === this.microphoneGeneration) {
          this.microphoneOn = false;
          this.audio?.getTracks().forEach((t) => {
            t.enabled = false;
          });
          this.camera.setMicrophoneOn(false);
          this.onChange?.();
          throw error;
        }
        return;
      }
      if (this.disposed || generation !== this.microphoneGeneration) {
        stream.getTracks().forEach((t) => t.stop());
        return;
      }
      if (this.audio) {
        this.streams.delete(this.audio.id);
        this.audio.getTracks().forEach((t) => t.stop());
      }
      this.audio = stream;
      this.streams.set(stream.id, {
        stream,
        info: { id: stream.id, kind: 'audio', label: 'Mikrofon', muted: !on },
      });
    }
    this.microphoneOn = on;
    this.audio?.getAudioTracks().forEach((t) => {
      t.enabled = on;
    });
    if (this.audio) this.streams.get(this.audio.id)!.info.muted = !on;
    this.camera.setMicrophoneOn(on);
    this.onChange?.();
  }
  async share(): Promise<void> {
    if (this.disposed) return;
    if (!navigator.mediaDevices?.getDisplayMedia)
      throw new Error('Dieser Browser bietet keine Bildschirmfreigabe.');
    if (
      [...this.streams.values()].filter((s) => s.info.kind === 'screen').length +
        this.sharingPending >=
      2
    )
      throw new Error('Es können bis zu zwei Fenster gleichzeitig freigegeben werden.');
    this.sharingPending++;
    let stream: MediaStream;
    try {
      stream = await navigator.mediaDevices.getDisplayMedia({
        video: {
          frameRate: { ideal: 10, max: 15 },
          width: { ideal: 1920 },
          height: { ideal: 1080 },
        },
        audio: false,
      });
    } finally {
      this.sharingPending--;
    }
    if (this.disposed) {
      stream.getTracks().forEach((t) => t.stop());
      return;
    }
    const track = stream.getVideoTracks()[0];
    this.streams.set(stream.id, {
      stream,
      info: {
        id: stream.id,
        kind: 'screen',
        label: track.label || 'Bildschirmfreigabe',
        muted: false,
      },
    });
    track.onended = () => this.stopShare(stream.id);
    this.onChange?.();
  }
  stopShare(id: string) {
    const source = this.streams.get(id);
    if (source?.info.kind !== 'screen') return;
    source.stream.getTracks().forEach((t) => {
      t.onended = null;
      t.stop();
    });
    this.streams.delete(id);
    this.onChange?.();
  }
  infos(): StreamInfo[] {
    return [...this.streams.values()].map(({ info }) => ({
      ...info,
      muted:
        info.kind === 'camera'
          ? !this.cameraOn
          : info.kind === 'audio'
            ? !this.microphoneOn
            : info.muted,
    }));
  }
  dispose() {
    this.disposed = true;
    this.microphoneGeneration++;
    this.microphoneOn = false;
    this.cameraOn = false;
    this.camera.dispose();
    this.streams.forEach((s) => s.stream.getTracks().forEach((t) => t.stop()));
    this.streams.clear();
  }
}
