# Vozerio

Chamadas de voz em grupo, sem cadastro. Você abre o app, escolhe um nome e já pode criar um
servidor, montar grupos e conversar. Um servidor próprio, em Rust, faz a ponte entre as pessoas.

Esta primeira versão tem só áudio: não há vídeo, compartilhamento de tela nem mensagens de texto.

## Baixar

Cada versão tem os programas prontos para Linux e Windows na página de
[releases](https://github.com/gsmatheus/vozerio/releases). Descompacte e abra `vozerio`. O Windows
pode avisar que não conhece o programa, porque ele ainda não é assinado: clique em "Mais informações"
e em "Executar assim mesmo".

## Quando o app não abre

Cada abertura grava um registro, e o da vez anterior fica ao lado como `vozerio-anterior.log`:

- Windows: `%APPDATA%\vozerio\logs\vozerio.log` (cole o caminho no Explorer)
- Linux: `~/.config/vozerio/logs/vozerio.log`

No Windows, um erro que impede a abertura também aparece numa caixa na tela. Se o arquivo nem for
criado, o programa não chegou a rodar: confira o antivírus, o SmartScreen e o Visualizador de Eventos.

Se o OpenGL não abrir no Windows (máquina virtual, acesso remoto), o app reabre sozinho com DirectX,
com os cantos retos. Para forçar esse caminho, defina `VOZERIO_DIRECTX=1`.

## Rodar pelo código

Precisa de Rust 1.95 ou mais novo, `cmake` e um compilador C. No Ubuntu/Zorin/Debian:

```bash
sudo apt install build-essential cmake pkg-config libasound2-dev
```

Servidor (porta UDP 4720, dados em `./data`):

```bash
cargo run --release -p vozerio-server
```

App, em outro terminal:

```bash
cargo run --release -p vozerio
```

Para conversar com alguém de fora, o servidor precisa estar em uma máquina com a porta
**UDP 4720** aberta, e a pessoa digita o endereço dela na tela de entrada.

Para abrir um segundo app no mesmo computador, com outro ID:

```bash
VOZERIO_HOME=/tmp/vozerio-2 cargo run --release -p vozerio
```

## Servidor no EasyPanel

A imagem `ghcr.io/gsmatheus/vozerio-server` já traz tudo, inclusive o banco (SQLite).

1. Crie um serviço do tipo **App** e, em **Source > Docker Image**, use
   `ghcr.io/gsmatheus/vozerio-server:latest`.
2. Em **Storage**, adicione um **Volume** montado em `/data`. Lá ficam o banco e o certificado; sem o
   volume, cada atualização apaga os servidores e os apps passam a recusar a conexão.
3. Em **Advanced > Ports**, publique a porta **4720** para o destino **4720**, protocolo **UDP**, e
   libere a mesma porta no firewall da máquina. Não use a aba Domains, que é só para sites.
4. Clique em **Deploy**. No app, digite o IP da máquina ou um domínio que aponte para ele. Na
   Cloudflare, deixe o registro como "Somente DNS".
5. Para atualizar sozinho a cada versão, copie a **Deployment Trigger** da aba **Deployments** e
   guarde como segredo `EASYPANEL_DEPLOY_URL` em **Settings > Secrets and variables > Actions** no
   GitHub.

Rode uma única cópia do serviço: o banco e as chamadas ficam dentro dela.

## Lançar uma versão

Commits na `main` só rodam os testes. Para lançar, com tudo já commitado:

```bash
./release.sh 0.0.2
```

O comando muda a versão, cria a tag `v0.0.2` e envia. O GitHub então testa, gera os programas de Linux
e Windows, publica a imagem do servidor, cria a release e avisa o EasyPanel.

## Como funciona

| Parte | Pasta | O que faz |
| --- | --- | --- |
| Protocolo | `crates/protocol` | Mensagens trocadas entre app e servidor |
| Servidor | `crates/server` | Confere o ID, guarda servidores e grupos (SQLite) e repassa a voz |
| Núcleo do app | `crates/client-core` | Identidade, conexão, microfone, codec e reprodução |
| App | `crates/app` | Telas (egui) |

- **ID único:** na primeira abertura o app cria um par de chaves Ed25519. A chave pública é o ID;
  a privada fica em `~/.config/vozerio/identity.key` (Linux) e nunca sai do computador. Quem perde
  esse arquivo perde o ID, então guarde uma cópia. Quem copia o arquivo consegue se passar por você.
- **Voz:** Opus a 32 kbps em datagramas QUIC. O servidor copia cada quadro para o resto do grupo,
  sem decodificar.
- **Segurança:** a conexão com o servidor é criptografada (TLS 1.3), mas não é de ponta a ponta:
  quem administra o servidor consegue acessar a voz. O app memoriza o certificado na primeira
  conexão e recusa se ele mudar.

- **Sua marca:** cada pessoa tem uma forma desenhada a partir do ID, sempre a mesma em qualquer
  computador. Cheia é microfone aberto, com ondas é quem está falando, só o contorno é microfone
  fechado.
- **Som:** os ajustes, no alto da tela Início, deixam escolher microfone e saída, ouvir a própria voz
  e arrastar a linha de corte do ruído. Na chamada, a tecla M fecha e abre o microfone.

App e servidor precisam ser da mesma versão. Ao atualizar, reinicie o servidor: os dados antigos são
convertidos sozinhos.

## Limites atuais

- Não há cancelamento de eco: use fone de ouvido.
- Redes que bloqueiam UDP não conseguem conectar.

## Testes

```bash
cargo test --workspace
```

Para ver uma tela com dados de exemplo, sem servidor, use o modo `demo`. Os números de 1 a 12 são as
telas do Figma, `100 + N` é uma chamada com mais N pessoas e `200` é o Início cheio:

```bash
VOZERIO_DEMO=4 cargo run -p vozerio --features demo
```
