import type { ApiError } from './api';
import { loadMessage } from './draft.svelte';
import { duration, t } from './i18n';

const ERRORS = {
  user_exists: 'users_err_exists',
  user_name_invalid: 'users_err_name',
  password_length: 'users_password_rule',
  last_engineer: 'users_err_last',
  own_account: 'users_err_own',
  local_account_only: 'users_err_local_only',
  bad_credentials: 'account_wrong',
  not_active: 'agents_not_active',
} as const;

/** An account of a directory or sign-in service (the server names it `ldap:…` or `oidc:…`). */
export const fromDirectory = (user: string) => /^(ldap|oidc):/.test(user);

/** What the server said against a change of an account. */
export function accountError(error: ApiError): string {
  if (error.code === 'too_many_attempts') return t('too_many_attempts', { wait: duration(error.retryAfter) });
  return Object.hasOwn(ERRORS, error.code) ? t(ERRORS[error.code as keyof typeof ERRORS]) : loadMessage(error);
}
