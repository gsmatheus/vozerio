//! Microfone → Opus → rede, e rede → Opus → alto-falante.
//!
//! Os callbacks da placa de som só copiam amostras de/para filas sem bloqueio. Todo o resto
//! (codec, mixagem) roda em uma thread própria. O ritmo da reprodução vem da própria placa:
//! um quadro novo só é produzido quando a fila de saída baixa.

use crate::jitter::{Jitter, Playout};
use anyhow::{Result, anyhow, bail};
use bytes::{Bytes, BytesMut};
use cpal::{
    BufferSize, DeviceId, ErrorKind, FromSample, SampleFormat, SizedSample, Stream, StreamConfig,
    SupportedStreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use opus::{Application, Bitrate, Channels, Decoder, Encoder};
use ringbuf::{
    HeapCons, HeapProd, HeapRb,
    traits::{Consumer, Observer, Producer, Split},
};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed},
        mpsc::{SyncSender, TrySendError, sync_channel},
    },
    time::{Duration, Instant},
};
use vozerio_protocol::{FRAME_SAMPLES, MAX_OPUS_BYTES, SAMPLE_RATE, SpeakerId};

const BITRATE: i32 = 32_000;
/// Continua transmitindo por este tempo depois que o volume cai, para não cortar palavras.
const GATE_HOLD: Duration = Duration::from_millis(400);
const SPEAKING_FOR: Duration = Duration::from_millis(250);
const REOPEN_AFTER: Duration = Duration::from_secs(2);
/// De quanto em quanto tempo confere se o aparelho certo mudou.
const FOLLOW_DEVICE: Duration = Duration::from_secs(3);
/// Quadros de volume guardados para desenhar a voz (20 ms cada).
pub const HISTORY: usize = 160;
/// Folga de "ouvir minha voz", para a reprodução não engasgar.
const MONITOR_DELAY: usize = 3 * FRAME_SAMPLES;
const CHIME: usize = SAMPLE_RATE as usize * 9 / 10;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Problem {
    /// Nenhum aparelho encontrado.
    Missing,
    /// O aparelho existe, mas não abriu.
    Failed,
}

/// Valores compartilhados entre a tela, a rede e a thread de áudio.
#[derive(Default)]
pub struct AudioShared {
    pub muted: AtomicBool,
    gate: AtomicU32,
    level: AtomicU32,
    /// Não reinicia ao trocar de grupo: quem escuta usa a sequência para ordenar.
    seq: AtomicU32,
    last_sent: Mutex<Option<Instant>>,
    speaking: Mutex<HashMap<SpeakerId, Instant>>,
    /// Volume de cada pessoa no quadro que está tocando.
    voice_levels: Mutex<HashMap<SpeakerId, f32>>,
    history: Mutex<VecDeque<f32>>,
    mic_problem: Mutex<Option<Problem>>,
    output_problem: Mutex<Option<Problem>>,
    /// Aparelhos escolhidos (microfone e saída); `None` é o padrão do sistema.
    chosen: Mutex<[Option<String>; 2]>,
    changed: AtomicU32,
    /// Devolve a própria voz no fone, depois do corte de ruído.
    pub hear_myself: AtomicBool,
    chime: AtomicBool,
    /// Não abre microfone nem saída; os testes de chamada usam para não mexer no som da máquina.
    pub no_devices: AtomicBool,
}

impl AudioShared {
    pub fn set_gate(&self, gate: f32) {
        self.gate.store(gate.to_bits(), Relaxed);
    }

    /// Volume atual do microfone (RMS, 0 a 1).
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Relaxed))
    }

    pub fn is_transmitting(&self) -> bool {
        self.last_sent.lock().unwrap().is_some_and(|t| t.elapsed() < SPEAKING_FOR)
    }

    pub fn is_speaking(&self, speaker: SpeakerId) -> bool {
        self.speaking.lock().unwrap().get(&speaker).is_some_and(|t| t.elapsed() < SPEAKING_FOR)
    }

    /// Volumes mais recentes do microfone, do mais antigo para o mais novo.
    pub fn history(&self) -> Vec<f32> {
        self.history.lock().unwrap().iter().copied().collect()
    }

    pub fn mic_problem(&self) -> Option<Problem> {
        *self.mic_problem.lock().unwrap()
    }

    pub fn output_problem(&self) -> Option<Problem> {
        *self.output_problem.lock().unwrap()
    }

    /// Volume da voz de outra pessoa do grupo, na mesma escala de `level`.
    pub fn voice_level(&self, speaker: SpeakerId) -> Option<f32> {
        self.voice_levels.lock().unwrap().get(&speaker).copied()
    }

    /// Ninguém ouve a pessoa: por escolha dela ou por falta de microfone.
    pub fn is_closed(&self) -> bool {
        self.muted.load(Relaxed) || self.mic_problem().is_some()
    }

    pub fn choose_devices(&self, microphone: Option<String>, output: Option<String>) {
        *self.chosen.lock().unwrap() = [microphone, output];
        self.changed.fetch_add(1, Relaxed);
    }

    pub fn play_chime(&self) {
        self.chime.store(true, Relaxed);
    }

    fn push_level(&self, level: f32) {
        self.level.store(level.to_bits(), Relaxed);
        let mut history = self.history.lock().unwrap();
        if history.len() == HISTORY {
            history.pop_front();
        }
        history.push_back(level);
    }

    fn heard(&self, speaker: SpeakerId) {
        let mut speaking = self.speaking.lock().unwrap();
        speaking.retain(|_, t| t.elapsed() < SPEAKING_FOR);
        speaking.insert(speaker, Instant::now());
    }
}

/// Áudio de uma chamada. O microfone fica aberto só enquanto isto existir.
pub struct Engine {
    voice: SyncSender<Bytes>,
    stop: Arc<AtomicBool>,
    flush: Arc<AtomicBool>,
}

impl Engine {
    /// `send` recebe pacotes prontos para o servidor (`seq + opus`).
    pub fn start(shared: Arc<AudioShared>, send: impl Fn(Bytes) + Send + 'static) -> Result<Self> {
        let (voice, packets) = sync_channel(256);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let flush = Arc::new(AtomicBool::new(false));
        let flush_flag = flush.clone();
        let mut capture = Capture::new()?;
        std::thread::Builder::new().name("vozerio-audio".into()).spawn(move || {
            let mut devices = Devices::default();
            let mut mixer = Mixer::default();
            while !stop_flag.load(Relaxed) {
                if !shared.no_devices.load(Relaxed) {
                    devices.ensure_open(&shared);
                }
                if flush_flag.swap(false, Relaxed) {
                    while packets.try_recv().is_ok() {}
                    mixer.voices.clear();
                    mixer.myself.clear();
                    if let Some(input) = &mut devices.input {
                        input.read(&mut capture.pending);
                    }
                    capture.reset();
                }
                if shared.chime.swap(false, Relaxed) {
                    mixer.chime = Some(0);
                }
                while let Ok(packet) = packets.try_recv() {
                    if let Some(speaker) = mixer.receive(packet) {
                        shared.heard(speaker);
                    }
                }
                if let Some(input) = &mut devices.input {
                    capture.run(input, &shared, &mut mixer, &send);
                }
                if let Some(output) = &mut devices.output {
                    output.fill(&mut mixer);
                }
                let mut levels = shared.voice_levels.lock().unwrap();
                levels.clear();
                levels.extend(mixer.voices.iter().map(|(id, v)| (*id, v.level)));
                drop(levels);
                std::thread::sleep(Duration::from_millis(4));
            }
            shared.level.store(0, Relaxed);
            shared.history.lock().unwrap().clear();
            shared.voice_levels.lock().unwrap().clear();
            *shared.mic_problem.lock().unwrap() = None;
            *shared.output_problem.lock().unwrap() = None;
        })?;
        Ok(Self { voice, stop, flush })
    }

    /// Esquece o que está captado e na fila para tocar.
    pub fn flush(&self) {
        self.flush.store(true, Relaxed);
    }

    /// Entrega um pacote vindo do servidor (`falante + seq + opus`).
    pub fn receive(&self, packet: Bytes) {
        // Fila cheia significa áudio travado; descartar é melhor que acumular atraso.
        if let Err(TrySendError::Disconnected(_)) = self.voice.try_send(packet) {
            tracing::warn!("a thread de áudio parou");
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

// ---------- Codec e mixagem (não dependem da placa de som) ----------

struct Capture {
    encoder: Encoder,
    pending: Vec<f32>,
    open_until: Option<Instant>,
    buf: [u8; MAX_OPUS_BYTES],
}

impl Capture {
    fn new() -> Result<Self> {
        let mut encoder = Encoder::new(SAMPLE_RATE, Channels::Mono, Application::Voip)?;
        encoder.set_bitrate(Bitrate::Bits(BITRATE))?;
        encoder.set_inband_fec(true)?;
        encoder.set_packet_loss_perc(10)?;
        // Taxa constante: o tamanho dos pacotes cifrados não revela o que está sendo dito.
        encoder.set_vbr(false)?;
        Ok(Self { encoder, pending: Vec::new(), open_until: None, buf: [0; MAX_OPUS_BYTES] })
    }

    fn reset(&mut self) {
        self.pending.clear();
        self.open_until = None;
        if let Err(e) = self.encoder.reset_state() {
            tracing::warn!("reiniciando o codificador: {e}");
        }
    }

    fn run(&mut self, input: &mut Input, shared: &AudioShared, mixer: &mut Mixer, send: &impl Fn(Bytes)) {
        input.read(&mut self.pending);
        self.encode_pending(shared, mixer, send);
    }

    fn encode_pending(&mut self, shared: &AudioShared, mixer: &mut Mixer, send: &impl Fn(Bytes)) {
        let whole = self.pending.len() / FRAME_SAMPLES * FRAME_SAMPLES;
        let frames: Vec<f32> = self.pending.drain(..whole).collect();
        for frame in frames.as_chunks::<FRAME_SAMPLES>().0 {
            self.frame(frame, shared, send);
            if shared.hear_myself.load(Relaxed) {
                mixer.hear_myself(frame, self.open_until.is_some());
            } else {
                mixer.myself.clear();
            }
        }
    }

    fn frame(&mut self, frame: &[f32], shared: &AudioShared, send: &impl Fn(Bytes)) {
        let level = rms(frame);
        shared.push_level(level);

        let now = Instant::now();
        let was_open = self.open_until.is_some();
        if shared.muted.load(Relaxed) {
            self.open_until = None;
        } else if level >= f32::from_bits(shared.gate.load(Relaxed)) {
            self.open_until = Some(now + GATE_HOLD);
        } else if self.open_until.is_some_and(|t| now >= t) {
            self.open_until = None;
        }

        if self.open_until.is_some() {
            match self.encoder.encode_float(frame, &mut self.buf) {
                Ok(n) => {
                    send(packet(shared, &self.buf[..n]));
                    *shared.last_sent.lock().unwrap() = Some(now);
                }
                Err(e) => tracing::warn!("codificando voz: {e}"),
            }
        } else if was_open {
            send(packet(shared, &[])); // fim do trecho de fala
        }
    }
}

fn packet(shared: &AudioShared, opus: &[u8]) -> Bytes {
    let mut out = BytesMut::with_capacity(4 + opus.len());
    out.extend_from_slice(&shared.seq.fetch_add(1, Relaxed).to_be_bytes());
    out.extend_from_slice(opus);
    out.freeze()
}

struct Voice {
    jitter: Jitter,
    decoder: Decoder,
    last: Instant,
    level: f32,
}

#[derive(Default)]
struct Mixer {
    voices: HashMap<SpeakerId, Voice>,
    myself: VecDeque<f32>,
    /// Posição no som de teste, se estiver tocando.
    chime: Option<usize>,
}

impl Mixer {
    /// Devolve quem está falando, se o pacote tiver voz.
    fn receive(&mut self, mut packet: Bytes) -> Option<SpeakerId> {
        if packet.len() < 8 {
            return None;
        }
        let opus = packet.split_off(8);
        let speaker = u32::from_be_bytes(packet[..4].try_into().ok()?);
        let seq = u32::from_be_bytes(packet[4..].try_into().ok()?);
        let voice = match self.voices.entry(speaker) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => e.insert(Voice {
                jitter: Jitter::default(),
                decoder: Decoder::new(SAMPLE_RATE, Channels::Mono).ok()?,
                last: Instant::now(),
                level: 0.0,
            }),
        };
        voice.last = Instant::now();
        let has_voice = !opus.is_empty();
        voice.jitter.push(seq, opus);
        has_voice.then_some(speaker)
    }

    fn hear_myself(&mut self, frame: &[f32], open: bool) {
        if self.myself.is_empty() {
            self.myself.extend([0.0; MONITOR_DELAY]);
        }
        // Se a saída parar, não acumula atraso.
        if self.myself.len() < 4 * MONITOR_DELAY {
            self.myself.extend(frame.iter().map(|s| if open { *s } else { 0.0 }));
        }
    }

    /// Produz os próximos 20 ms com todas as vozes somadas.
    fn next_frame(&mut self) -> [f32; FRAME_SAMPLES] {
        let mut mix = [0.0; FRAME_SAMPLES];
        self.voices.retain(|_, v| v.last.elapsed() < Duration::from_secs(60));
        for voice in self.voices.values_mut() {
            let mut pcm = [0.0; FRAME_SAMPLES];
            let decoded = match voice.jitter.pop() {
                Playout::Silence => {
                    voice.level = 0.0;
                    continue;
                }
                Playout::Frame(data) => voice.decoder.decode_float(&data, &mut pcm, false),
                Playout::Lost { next: Some(next) } => voice.decoder.decode_float(&next, &mut pcm, true),
                Playout::Lost { next: None } => voice.decoder.decode_float(&[], &mut pcm, false),
            };
            // Um quadro corrompido vira silêncio.
            if decoded.is_ok() {
                voice.level = rms(&pcm);
                mix.iter_mut().zip(pcm).for_each(|(m, s)| *m += s);
            }
        }
        for m in &mut mix {
            *m += self.myself.pop_front().unwrap_or(0.0);
        }
        if let Some(start) = self.chime {
            mix.iter_mut().enumerate().for_each(|(i, m)| *m += chime(start + i));
            self.chime = Some(start + FRAME_SAMPLES).filter(|n| *n < CHIME);
        }
        mix.map(|s| s.clamp(-1.0, 1.0))
    }
}

fn rms(frame: &[f32]) -> f32 {
    (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt()
}

/// Som de teste: duas notas curtas que somem aos poucos.
fn chime(n: usize) -> f32 {
    let note = |start: usize, hz: f32| {
        let Some(n) = n.checked_sub(start) else { return 0.0 };
        let t = n as f32 / SAMPLE_RATE as f32;
        (t * hz * std::f32::consts::TAU).sin() * (t * 200.0).min(1.0) * (-t * 6.0).exp() * 0.25
    };
    note(0, 523.25) + note(SAMPLE_RATE as usize / 5, 783.99)
}

/// Interpolação linear: simples e suficiente para voz. Só atua se a placa não aceitar 48 kHz.
struct Resampler {
    step: f64,
    pos: f64,
    prev: f32,
}

impl Resampler {
    fn new(from: u32, to: u32) -> Self {
        Self { step: from as f64 / to as f64, pos: 1.0, prev: 0.0 }
    }

    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.step == 1.0 {
            out.extend_from_slice(input);
            return;
        }
        for &sample in input {
            while self.pos <= 1.0 {
                out.push(self.prev + (sample - self.prev) * self.pos as f32);
                self.pos += self.step;
            }
            self.pos -= 1.0;
            self.prev = sample;
        }
    }
}

// ---------- Placa de som ----------

#[derive(Debug, Clone, PartialEq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeviceList {
    pub microphones: Vec<DeviceInfo>,
    pub outputs: Vec<DeviceInfo>,
    /// Nome dos aparelhos padrão do sistema.
    pub default_microphone: Option<String>,
    pub default_output: Option<String>,
}

/// Consulta o sistema e pode demorar: não chame na thread da tela.
pub fn list_devices() -> DeviceList {
    fn info(device: cpal::Device) -> Option<DeviceInfo> {
        let id = device.id().ok().filter(|id| !is_monitor(id))?;
        Some(DeviceInfo { id: id.to_string(), name: name(&device)? })
    }
    fn name(device: &cpal::Device) -> Option<String> {
        Some(device.description().ok()?.name().to_owned())
    }
    let host = cpal::default_host();
    DeviceList {
        microphones: host.input_devices().map(|d| d.filter_map(info).collect()).unwrap_or_default(),
        outputs: host.output_devices().map(|d| d.filter_map(info).collect()).unwrap_or_default(),
        default_microphone: host.default_input_device().as_ref().and_then(name),
        default_output: host.default_output_device().as_ref().and_then(name),
    }
}

#[derive(Clone, Copy)]
enum Side {
    Microphone,
    Output,
}

/// Aparelho escolhido ou, se ele não estiver ligado, o padrão do sistema.
fn find_device(host: &cpal::Host, side: Side, shared: &AudioShared) -> Option<cpal::Device> {
    let chosen = shared.chosen.lock().unwrap()[side as usize].clone();
    let chosen = chosen.and_then(|id| id.parse::<DeviceId>().ok()).and_then(|id| host.device_by_id(&id));
    chosen.or_else(|| match side {
        Side::Microphone => host.default_input_device().filter(|d| !d.id().is_ok_and(|id| is_monitor(&id))),
        Side::Output => host.default_output_device(),
    })
}

/// Um "monitor" grava o que sai na caixa de som; não é um microfone.
fn is_monitor(id: &DeviceId) -> bool {
    id.id().ends_with(".monitor")
}

fn is_pulse(host: &cpal::Host) -> bool {
    host.id().name() == "PulseAudio"
}

#[derive(Default)]
struct Devices {
    host: Option<cpal::Host>,
    input: Option<Input>,
    output: Option<Output>,
    retry_at: Option<Instant>,
    follow_at: Option<Instant>,
    /// Última escolha de aparelhos aplicada.
    applied: u32,
}

impl Devices {
    /// Abre o que falta e reabre o que caiu (por exemplo, um fone desconectado).
    fn ensure_open(&mut self, shared: &AudioShared) {
        let now = Instant::now();
        if self.input.as_ref().is_some_and(|i| i.broken.load(Relaxed)) {
            self.input = None;
        }
        if self.output.as_ref().is_some_and(|o| o.broken.load(Relaxed)) {
            self.output = None;
        }
        let changed = shared.changed.load(Relaxed);
        if changed != self.applied || self.follow_at.is_some_and(|t| now >= t) {
            if changed != self.applied {
                self.applied = changed;
                self.retry_at = None;
            }
            self.close_replaced(shared);
        }
        if (self.input.is_some() && self.output.is_some()) || self.retry_at.is_some_and(|t| now < t) {
            return;
        }
        self.retry_at = Some(now + REOPEN_AFTER);
        let host = self.host.insert(cpal::default_host());
        // Os outros sistemas avisam sozinhos quando o aparelho padrão muda.
        self.follow_at = is_pulse(host).then_some(now + FOLLOW_DEVICE);
        if self.output.is_none() {
            *shared.output_problem.lock().unwrap() = match find_device(host, Side::Output, shared) {
                None => Some(Problem::Missing),
                Some(device) => problem_of(Output::open(&device, is_pulse(host)), &mut self.output),
            };
        }
        if self.input.is_none() {
            *shared.mic_problem.lock().unwrap() = match find_device(host, Side::Microphone, shared) {
                None => Some(Problem::Missing),
                Some(device) => problem_of(Input::open(&device, is_pulse(host)), &mut self.input),
            };
        }
    }

    /// Fecha o aparelho que deixou de ser o certo, por escolha da pessoa ou do sistema.
    fn close_replaced(&mut self, shared: &AudioShared) {
        let Some(host) = &self.host else { return };
        self.follow_at = is_pulse(host).then_some(Instant::now() + FOLLOW_DEVICE);
        let wanted = |side| find_device(host, side, shared).and_then(|d| d.id().ok());
        if let Some(input) = &self.input
            && let Some(id) = wanted(Side::Microphone)
            && input.device != Some(id)
        {
            self.input = None;
            self.retry_at = None;
        }
        if let Some(output) = &self.output
            && let Some(id) = wanted(Side::Output)
            && output.device != Some(id)
        {
            self.output = None;
            self.retry_at = None;
        }
    }
}

fn problem_of<T>(opened: Result<T>, slot: &mut Option<T>) -> Option<Problem> {
    match opened {
        Ok(device) => {
            *slot = Some(device);
            None
        }
        Err(e) => {
            tracing::warn!("abrindo aparelho de som: {e:#}");
            Some(Problem::Failed)
        }
    }
}

fn log_device(what: &str, device: &cpal::Device, format: SampleFormat, rate: u32) {
    let name = device.description().map(|d| d.name().to_owned()).unwrap_or_default();
    tracing::info!("abrindo {what}: {name} ({format}, {rate} Hz)");
}

struct Input {
    _stream: Stream,
    samples: HeapCons<f32>,
    resampler: Resampler,
    device: Option<DeviceId>,
    broken: Arc<AtomicBool>,
}

impl Input {
    fn open(device: &cpal::Device, pulse: bool) -> Result<Self> {
        let config = pick_config(device.default_input_config()?, device.supported_input_configs()?);
        let (format, config) = (config.sample_format(), stream_config(config, pulse));
        let rate = config.sample_rate;
        log_device("microfone", device, format, rate);
        let (samples_in, samples) = HeapRb::new(rate as usize).split();
        let broken = Arc::new(AtomicBool::new(false));
        let stream = match format {
            SampleFormat::F32 => input_stream::<f32>(device, config, samples_in, broken.clone()),
            SampleFormat::I16 => input_stream::<i16>(device, config, samples_in, broken.clone()),
            SampleFormat::I32 => input_stream::<i32>(device, config, samples_in, broken.clone()),
            other => bail!("formato {other} não suportado"),
        }?;
        stream.play()?;
        let resampler = Resampler::new(rate, SAMPLE_RATE);
        Ok(Self { _stream: stream, samples, resampler, device: device.id().ok(), broken })
    }

    fn read(&mut self, out: &mut Vec<f32>) {
        let mut chunk = [0.0; 512];
        loop {
            let n = self.samples.pop_slice(&mut chunk);
            if n == 0 {
                return;
            }
            self.resampler.process(&chunk[..n], out);
        }
    }
}

struct Output {
    _stream: Stream,
    samples: HeapProd<f32>,
    resampler: Resampler,
    rate: usize,
    /// Maior bloco que a placa já pediu de uma vez.
    largest_request: Arc<AtomicUsize>,
    scratch: Vec<f32>,
    device: Option<DeviceId>,
    broken: Arc<AtomicBool>,
}

impl Output {
    fn open(device: &cpal::Device, pulse: bool) -> Result<Self> {
        let config = pick_config(device.default_output_config()?, device.supported_output_configs()?);
        let (format, config) = (config.sample_format(), stream_config(config, pulse));
        let rate = config.sample_rate;
        log_device("saída de som", device, format, rate);
        let (samples, samples_out) = HeapRb::new(rate as usize).split();
        let broken = Arc::new(AtomicBool::new(false));
        let largest = Arc::new(AtomicUsize::new(0));
        let (b, l) = (broken.clone(), largest.clone());
        let stream = match format {
            SampleFormat::F32 => output_stream::<f32>(device, config, samples_out, l, b),
            SampleFormat::I16 => output_stream::<i16>(device, config, samples_out, l, b),
            SampleFormat::I32 => output_stream::<i32>(device, config, samples_out, l, b),
            other => bail!("formato {other} não suportado"),
        }?;
        stream.play()?;
        Ok(Self {
            _stream: stream,
            samples,
            resampler: Resampler::new(SAMPLE_RATE, rate),
            rate: rate as usize,
            largest_request: largest,
            scratch: Vec::new(),
            device: device.id().ok(),
            broken,
        })
    }

    /// Mantém na fila um bloco da placa mais 20 ms de folga.
    fn fill(&mut self, mixer: &mut Mixer) {
        let margin = self.rate / 50;
        let target = (self.largest_request.load(Relaxed) + margin).clamp(2 * margin, self.rate / 2);
        while self.samples.occupied_len() < target {
            self.scratch.clear();
            self.resampler.process(&mixer.next_frame(), &mut self.scratch);
            self.samples.push_slice(&self.scratch);
        }
    }
}

/// Prefere 48 kHz, a taxa do Opus, mantendo o formato e os canais padrão da placa.
fn pick_config(
    default: SupportedStreamConfig,
    supported: impl Iterator<Item = cpal::SupportedStreamConfigRange>,
) -> SupportedStreamConfig {
    let known = matches!(default.sample_format(), SampleFormat::F32 | SampleFormat::I16 | SampleFormat::I32);
    if known && default.sample_rate() == SAMPLE_RATE {
        return default;
    }
    let format = if known { default.sample_format() } else { SampleFormat::F32 };
    supported
        .filter(|c| c.channels() == default.channels() && c.sample_format() == format)
        .find_map(|c| c.try_with_sample_rate(SAMPLE_RATE))
        .unwrap_or(default)
}

/// O PulseAudio, sem um tamanho pedido, usa filas longas demais para uma conversa.
fn stream_config(config: SupportedStreamConfig, pulse: bool) -> StreamConfig {
    let mut config = config.config();
    if pulse {
        config.buffer_size = BufferSize::Fixed(config.sample_rate / 100);
    }
    config
}

fn on_error(broken: Arc<AtomicBool>) -> impl FnMut(cpal::Error) + Send + 'static {
    move |e| match e.kind() {
        ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged => {
            tracing::debug!("placa de som: {e}")
        }
        _ => {
            tracing::warn!("placa de som: {e}");
            broken.store(true, Relaxed);
        }
    }
}

fn input_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mut samples: HeapProd<f32>,
    broken: Arc<AtomicBool>,
) -> Result<Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    device
        .build_input_stream(
            config,
            move |data: &[T], _| {
                for frame in data.chunks_exact(channels) {
                    let sum: f32 = frame.iter().map(|s| f32::from_sample_(*s)).sum();
                    let _ = samples.try_push(sum / channels as f32);
                }
            },
            on_error(broken),
            None,
        )
        .map_err(|e| anyhow!(e))
}

fn output_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mut samples: HeapCons<f32>,
    largest_request: Arc<AtomicUsize>,
    broken: Arc<AtomicBool>,
) -> Result<Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels as usize;
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                largest_request.fetch_max(data.len() / channels, Relaxed);
                for frame in data.chunks_exact_mut(channels) {
                    frame.fill(T::from_sample_(samples.try_pop().unwrap_or(0.0)));
                }
            },
            on_error(broken),
            None,
        )
        .map_err(|e| anyhow!(e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn tone(samples: usize) -> Vec<f32> {
        (0..samples).map(|n| (n as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.3).collect()
    }

    fn rms(s: &[f32]) -> f32 {
        (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt()
    }

    /// Passa amostras pelo mesmo caminho do microfone e devolve os pacotes gerados.
    fn capture(shared: &AudioShared, samples: Vec<f32>) -> Vec<Bytes> {
        let sent = RefCell::new(Vec::new());
        let mut c = Capture::new().unwrap();
        c.pending = samples;
        c.encode_pending(shared, &mut Mixer::default(), &|p| sent.borrow_mut().push(p));
        sent.into_inner()
    }

    fn from_speaker(speaker: u32, packet: &Bytes) -> Bytes {
        [&speaker.to_be_bytes()[..], packet].concat().into()
    }

    #[test]
    fn voz_chega_do_outro_lado() {
        let shared = AudioShared::default();
        shared.set_gate(0.01);
        let packets = capture(&shared, tone(FRAME_SAMPLES * 20));
        assert_eq!(packets.len(), 20);
        let mut mixer = Mixer::default();
        let mut heard = Vec::new();
        for (n, p) in packets.iter().enumerate() {
            if n != 8 {
                assert_eq!(mixer.receive(from_speaker(7, p)), Some(7)); // um pacote se perde
            }
            heard.extend(mixer.next_frame());
        }
        let level = rms(&heard[FRAME_SAMPLES * 10..FRAME_SAMPLES * 18]);
        assert!((0.15..0.3).contains(&level), "volume {level}");
    }

    #[test]
    fn silencio_e_mudo_nao_transmitem() {
        let shared = AudioShared::default();
        shared.set_gate(0.01);
        assert!(capture(&shared, vec![0.0; FRAME_SAMPLES * 5]).is_empty());
        shared.muted.store(true, Relaxed);
        assert!(capture(&shared, tone(FRAME_SAMPLES * 5)).is_empty());
    }

    #[test]
    fn ouvir_minha_voz_respeita_o_corte() {
        let shared = AudioShared::default();
        shared.set_gate(0.01);
        shared.hear_myself.store(true, Relaxed);
        let play = |samples: Vec<f32>| {
            let mut mixer = Mixer::default();
            let mut c = Capture::new().unwrap();
            c.pending = samples;
            c.encode_pending(&shared, &mut mixer, &|_| {});
            (0..5).flat_map(|_| mixer.next_frame()).collect::<Vec<_>>()
        };
        assert!(rms(&play(tone(FRAME_SAMPLES * 5))) > 0.1);
        assert_eq!(rms(&play(vec![0.005; FRAME_SAMPLES * 5])), 0.0);
        assert_eq!(shared.history().len(), 10);
    }

    #[test]
    fn som_de_teste_toca_e_acaba() {
        let mut mixer = Mixer { chime: Some(0), ..Default::default() };
        assert!(rms(&mixer.next_frame()) > 0.05);
        (0..60).for_each(|_| _ = mixer.next_frame());
        assert_eq!(rms(&mixer.next_frame()), 0.0);
    }

    #[test]
    fn mistura_varias_pessoas_e_ignora_lixo() {
        let shared = AudioShared::default();
        let packets = capture(&shared, tone(FRAME_SAMPLES * 5));
        let mut mixer = Mixer::default();
        assert_eq!(mixer.receive(Bytes::from_static(b"curto")), None);
        for p in &packets {
            mixer.receive(from_speaker(1, p));
            mixer.receive(from_speaker(2, p));
            mixer.receive([&3u32.to_be_bytes()[..], &p[..4], &[0xff; 40]].concat().into());
        }
        (0..5).for_each(|_| assert!(mixer.next_frame().iter().all(|s| s.abs() <= 1.0)));
        assert_eq!(mixer.voices.len(), 3);
    }

    #[test]
    fn reamostra_na_proporcao_certa() {
        let mut out = Vec::new();
        let mut r = Resampler::new(44_100, 48_000);
        tone(44_100).chunks(333).for_each(|c| r.process(c, &mut out));
        assert!(out.len().abs_diff(48_000) <= 2, "{}", out.len());
        assert!((rms(&out) - 0.212).abs() < 0.01);
    }
}
