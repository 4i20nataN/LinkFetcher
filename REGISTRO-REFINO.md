# LinkFetcher · registro do refino iniciado em 02/01/2027

Base local `d2e52a8` (1.5.6), branch `main`. O trabalho começou com a árvore limpa e quatro commits locais anteriores a esta revisão. As evidências abaixo vêm do código e das execuções locais. As especificações antigas da pasta docs não foram usadas como critério de aceite.

## Primeiro ponto de controle · 03:54 UTC

O trabalho atingiu a integração de frontend, Rust e Kotlin. Neste ponto havia 31 arquivos rastreados modificados e 16 novos, incluindo espelhos Kotlin gerados. Nenhum commit, publicação, deploy, assinatura ou envio de mensagem a compradores. Esta seção registra o estado naquela hora. As validações posteriores ficam no final.

| Frente | Mudanças implementadas | Evidência neste ponto |
| --- | --- | --- |
| Desktop | Registro por tarefa cobre processo, tentativas e FFmpeg. stdout e stderr drenados em paralelo, memória por linha limitada e prazo para escoar pipes herdados. Busca tem prazo e teto de resultados. | Testes Rust com processo auxiliar que escreve nos dois pipes, timeout e cancelamento. |
| Entrega de mídia | Marcador after_move com caminho JSON. Resultado ausente, ambíguo, vazio ou fora da pasta é recusado. Recorte gera arquivo separado com [clip] e sufixo em colisões. | Testes de publicação, arquivo anterior preservado e recortes concorrentes. yt-dlp local com vídeo sintético, inclusive destino já existente. |
| Engine e metadados | Download de componentes com SHA incremental, controle de retomada e instalação concorrente, consulta de versão em cache. Metadados enxutos e leitura incremental de playlists. Preservação de Unicode em nomes e correção de seletores de vídeo vertical sem áudio. | Testes de integridade, intervalos HTTP, prefixos, cache, argumentos e parser. Sem atualizar binários ou trocar hashes. |
| Android | Tarefas em espera e em execução canceláveis, tentativa nativa exclusiva, diretório privado estável por ID, confirmação de saída por arquivo after_move, tentativas de formato e legenda no mesmo job, limpeza do cache e de parciais, contenção de logs pessoais. | Compilação Kotlin ArmDebug, oito testes Kotlin/JUnit locais e sincronização dos nove arquivos do plugin. A ponte Rust ainda precisava de compilação cruzada. |
| Fila | Ordem de execução alinhada à lista e persistida. Pausa individual libera vaga. Ações coletivas agrupadas. Retomada aguarda encerramento anterior. Eventos antigos e notificações tratados por tentativa/transição. | Testes de retomada, reordenação, lote de 1.000 itens com uma gravação por ação, notificações e poll Android simulado. |
| Dados do usuário | Limpar cache preserva Baixar depois. Importação valida, deduplica e agrupa gravações. Reset limpa cópias do histórico e preserva licença e Baixar depois. Importação e reset bloqueados com tarefas pendentes. | Testes de armazenamento, quota, entradas inválidas, duplicatas e preservação de dados. |
| Interface | Comentário CSS corrigido para manter a regra full-noblur. Cache de sondagens com validade e reutilização de chamadas concorrentes. Busca limpa erro e estado de carregamento ao usar cache. | CSS inválido reproduzido no build anterior. Faltava verificar novamente o build e a regra no navegador. |

### Resultados disponíveis na primeira conferência

- Antes das alterações, passaram 136 testes Vitest, 41 Rust, cinco Playwright e a suíte Node do servidor legado. O build apresentou aviso de CSS.
- Durante a integração, passaram 64 testes Rust e o Clippy no Linux. Houve uma rodada intermediária de 144 testes Vitest. Novos testes foram adicionados depois.
- Os testes Android em JVM exercitam lógica Kotlin. A compilação de um módulo não comprova o funcionamento de um APK em aparelho.
- As validações de concorrência da fila usam simulações de IPC. Não foram feitos testes em Windows nativo nem com pagamentos reais.

### Decisões e limites já conhecidos

- O recorte conserva a mídia completa para evitar perda de arquivos. Isso ocupa espaço adicional.
- O isolamento no Android mantém a retomada nas novas pastas. Parciais de versões antigas na raiz não são automaticamente atribuídos a uma tarefa.
- O histórico de jobs Kotlin continua em memória. O armazenamento local do frontend não fornece transações entre chaves. A restauração em falhas de quota é de melhor esforço.
- A avaliação 9,5/10 é uma meta subjetiva. Os critérios verificáveis são preservação dos arquivos, cancelamento, integridade da distribuição, comportamento sob carga e testes por plataforma.

### Pendências neste ponto

1. Validar o contrato Rust/Kotlin para ARM64 e ARMv7 e o retorno estruturado de conclusão.
2. Honrar o destino escolhido no desktop com autorização da pasta, incluindo arquivos auxiliares.
3. Revisar consistência de emissão e entrega de licenças no Worker, sem tocar pagamentos ou serviços de produção.
4. Eliminar metadados simulados em respostas de erro e revisar a privacidade do cache e dos logs.
5. Reexecutar build, testes integrados, verificações de distribuição e medições locais. Registrar limitações de Windows e de dispositivo Android.

## Segundo ponto de controle · Segurança, Windows, Performance e Paridade Mobile

| Frente | Mudanças implementadas | Evidência verificada |
| --- | --- | --- |
| Segurança Desktop & Rede | `fs_fetch_cover` agora resolve DNS, rejeita IPs privados/CGNAT/loopback/link-local/IPv4-mapeado, fixa o IP validado contra DNS rebinding por hop (máx. 5 redirects) e lê em streaming com teto de 25 MiB (anti-OOM). `fs_open_path`, `fs_file_stat` e `fs_elect_finished` restritos ao diretório padrão ou ao último escolhido (`is_allowed_path`, bloqueio de UNC SMB). `write_description_file` com allowlist `.txt`/`.md`. CSP em `tauri.conf.json` com `connect-src` restrito aos hosts oficiais. | `cargo test` (**66/66**) e `cargo clippy --all-targets` limpos no Linux. |
| Compatibilidade Windows | `desktop.rs` força `PYTHONUTF8=1`/`PYTHONIOENCODING=utf-8` nos pipes, encerra árvore de processos com `taskkill /F /T /PID` no cancelamento, e faz retry curto em `PermissionDenied` no `persist_noclobber`/`rename_with_retry`. `destination.rs` e `fs_elect_finished` normalizam `\\?\` e caixa. `fs_open_path` usa `explorer /select,"..."` normalizado. `find_in_path` exige `.exe`. Fallback de pasta usa `std::env::temp_dir()`. `sanitize_description_name` trata nomes reservados (`CON`, `NUL`, `COM1..9`, etc.). | Compilação cruzada Windows não executada neste host Linux; lógica validada por revisão estática e `cargo test` local. |
| Segurança & Contrato Android | `YtDlpPlugin.kt`: `updateDownload` restringe URL ao repositório oficial, baixa em `filesDir/updates` e valida a assinatura do APK contra o próprio pacote (`verifyApkSignatureMatchesSelf`) antes de abrir o instalador. `execute` bloqueia flags perigosas (`--exec`, `--config-location`, `--batch-file`, `--cookies-from-browser`, `--plugin-dirs`), `emitOnUi` escapa o nome do evento, e `jobState` preserva `publicUri`. `capabilities/mobile.json` remove `fs:allow-app-write` e `fs:allow-app-read`. | `node scripts/sync-android-plugin.mjs --check` ok. Cross-compile Rust (`aarch64-linux-android`) e `./gradlew testArmDebugUnitTest` bloqueados neste ambiente (sem NDK instalado e `.gradle` somente leitura no sandbox). |
| Destino, Arquivos Auxiliares & Privacidade | `fs_save_description` e novo `fs_save_cover` honram `destination::directory` no desktop e publicam em `Downloads/<subdir>` no Android. `StoragePanel` torna `defaultDir` `readOnly` no desktop; `SettingsView` valida `fs_validate_destination` no boot, trata erros ao abrir pasta e limpa `universal_downloader_analyzer_state` no clear cache. `BackupPanel` preserva toast pós-reload e passa `subdir`; `FavoritesView` exporta no Android via `publishFile`. `i18n.ts` documenta envio de e-mail/`deviceId` no fluxo PRO opcional. | `npm run lint` (`tsc --noEmit`), **188/188 Vitest** (20 arquivos) e `npm run build:frontend` limpos. |
| Performance | `DownloadEngine` usa `subscribeItem(id)` para `LiveDownloadStats` em O(1) por tick (sem re-render global da lista nem `localStorage` a cada 500ms); `DownloadManager` memoiza `mediaCounts` em 1 passada; `js_runtime_args()` cacheado via `LazyLock`; `autostart_repair`, `fs_open_path`, `fs_save_description`, `fs_file_stat` e `fs_elect_finished` sem I/O bloqueante no runtime Tokio; `PlaylistResult` limitado a 5000 entradas. | Verificado em build de produção e testes unitários. |
| Worker de Licenças | `worker.mjs`: poda de IPs expirados em `rateOk`, `external_reference` fail-closed em `evaluatePayment`, inserção atômica de `device_slots` sob limite de 2 aparelhos, e timeout de 15s em reenvio manual/broadcast. | **32/32** testes em `server/worker/worker.test.mjs` (inclusos na suíte Vitest). |


