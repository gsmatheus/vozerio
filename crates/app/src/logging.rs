//! Registro em arquivo e aviso de erro. No Windows a versão final não tem terminal, então é por aqui
//! que se descobre por que o app não abriu.

use std::backtrace::Backtrace;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use tracing_subscriber::EnvFilter;
use vozerio_client_core::Profile;

/// Passando disso, o arquivo para de crescer até o app ser aberto de novo.
const LIMIT: u64 = 5 * 1024 * 1024;

static FILE: Mutex<Option<(File, u64)>> = Mutex::new(None);

/// `logs`, ao lado da identidade; sem pasta de configuração, a pasta temporária.
fn dir() -> PathBuf {
    let dir = Profile::default_dir().map(|d| d.join("logs"));
    match dir {
        Ok(dir) if fs::create_dir_all(&dir).is_ok() => dir,
        _ => std::env::temp_dir(),
    }
}

fn path() -> PathBuf {
    dir().join("vozerio.log")
}

/// Cada abertura começa um arquivo e guarda o anterior. `keep` continua o que já existe.
pub fn start(keep: bool) {
    // Aberto por um terminal, o app escreve nele também.
    #[cfg(windows)]
    windows::attach_console();

    let path = path();
    if !keep {
        let _ = fs::rename(&path, path.with_file_name("vozerio-anterior.log"));
    }
    let file = File::options().create(true).append(true).open(&path).ok();
    *FILE.lock().unwrap_or_else(PoisonError::into_inner) = file.map(|f| (f, 0));

    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "warn,vozerio=info,vozerio_client_core=info".into());
    tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false).with_writer(|| Tee).init();

    std::panic::set_hook(Box::new(|info| {
        let trace = Backtrace::force_capture();
        // Numa thread secundária o app segue aberto: basta registrar.
        if std::thread::current().name() == Some("main") {
            tracing::error!("{info}\n{trace}");
            alert(&format!("O Vozerio parou.\n\n{info}"));
        } else {
            tracing::error!("thread {:?}: {info}\n{trace}", std::thread::current().name());
        }
    }));
    #[cfg(windows)]
    windows::catch_crashes();

    tracing::info!(
        "Vozerio {} em {} {}, registro em {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        path.display()
    );
}

/// Quem desenha a janela: é o que mais varia de um computador para outro.
pub fn graphics(cc: &eframe::CreationContext<'_>) {
    if let Some(gl) = &cc.gl {
        use eframe::glow::{self, HasContext as _};
        // SAFETY: o contexto está ativo durante a criação do app, e só há leitura.
        let get = |what| unsafe { gl.get_parameter_string(what) };
        tracing::info!("OpenGL {} em {} ({})", get(glow::VERSION), get(glow::RENDERER), get(glow::VENDOR));
    }
    #[cfg(windows)]
    if let Some(state) = &cc.wgpu_render_state {
        tracing::info!("DirectX: {:?}", state.adapter.get_info());
    }
}

/// Erro que impede o app de continuar: vai para o registro e, no Windows, para uma caixa na tela.
pub fn fatal(error: &str) {
    tracing::error!("{error}");
    alert(&format!("O Vozerio não conseguiu abrir.\n\n{error}"));
}

fn alert(text: &str) {
    #[cfg(windows)]
    windows::message_box(&format!("{text}\n\nDetalhes em:\n{}", path().display()));
    #[cfg(not(windows))]
    let _ = text;
}

struct Tee;

impl Write for Tee {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _ = io::stderr().write_all(buf);
        if let Some((file, written)) = FILE.lock().unwrap_or_else(PoisonError::into_inner).as_mut()
            && *written < LIMIT
        {
            *written += buf.len() as u64;
            let _ = file.write_all(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(windows)]
mod windows {
    use std::ptr::null_mut;

    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    use windows_sys::Win32::System::Diagnostics::Debug::{EXCEPTION_POINTERS, SetUnhandledExceptionFilter};
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

    pub fn attach_console() {
        // SAFETY: sem argumentos por referência; falha sem efeito se não houver terminal.
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }

    pub fn message_box(text: &str) {
        // Os testes automáticos não têm quem feche a caixa.
        if std::env::var_os("VOZERIO_NO_DIALOG").is_some() {
            return;
        }
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (text, title) = (wide(text), wide("Vozerio"));
        // SAFETY: os dois textos terminam em zero e vivem até a função voltar.
        unsafe { MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR) };
    }

    /// Falhas dentro de um driver não são `panic`: sem isto o app some sem deixar nada.
    pub fn catch_crashes() {
        // SAFETY: a função tem a assinatura que o Windows espera e vale pelo processo inteiro.
        unsafe { SetUnhandledExceptionFilter(Some(crash)) };
    }

    unsafe extern "system" fn crash(info: *const EXCEPTION_POINTERS) -> i32 {
        // SAFETY: o Windows entrega ponteiros válidos enquanto a função roda.
        let record = unsafe { info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) };
        let (code, address) = record.map_or((0, null_mut()), |r| (r.ExceptionCode, r.ExceptionAddress));
        super::fatal(&format!(
            "O Windows encerrou o app (código {code:#010x} em {address:p}). Costuma ser o driver de vídeo ou de som."
        ));
        // Segue a busca, para o Visualizador de Eventos registrar a falha também.
        0
    }
}
