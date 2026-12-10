/**
 * Aviso do risco R45 (criptografia sem auditoria independente), mostrado
 * onde a pessoa decide confiar os dados ao programa: a tela de
 * boas-vindas e a criação do repositório. A CLI mostra o equivalente em
 * toda gravação (`panda_engine::ENCRYPTED_WARNING`). Sai quando a
 * auditoria fechar o R45.
 */
export const AUDIT_NOTICE =
  "A criptografia do PANDA BACKUP ainda não foi auditada por especialistas independentes. Mantenha sempre outra cópia dos seus dados importantes.";
