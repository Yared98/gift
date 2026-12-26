import React, { useState, useEffect, useRef } from 'react';
import { X, ShieldCheck, Mail } from 'lucide-react';
import type { User } from '../types';

declare global {
  interface Window {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    google?: any;
  }
}

interface AuthModalProps {
  isOpen: boolean;
  onClose: () => void;
  onSuccess: (user: User, token: string) => void;
}

export const AuthModal: React.FC<AuthModalProps> = ({ isOpen, onClose, onSuccess }) => {
  const [isLoading, setIsLoading] = useState(false);
  const [errorMsg, setErrorMsg] = useState('');
  const [gisLoaded, setGisLoaded] = useState(false);
  const [gisFailed, setGisFailed] = useState(false);
  const googleBtnRef = useRef<HTMLDivElement>(null);

  const clientId =
    import.meta.env.VITE_GOOGLE_CLIENT_ID ||
    '505681709545-koqgstp53tb9c4oviddsqg34m8auhhtg.apps.googleusercontent.com';

  useEffect(() => {
    if (!isOpen) return;

    const setupGoogle = () => {
      if (window.google?.accounts?.id) {
        setGisLoaded(true);
        setGisFailed(false);
        window.google.accounts.id.initialize({
          client_id: clientId,
          callback: async (response: { credential?: string }) => {
            if (!response.credential) return;
            setIsLoading(true);
            setErrorMsg('');

            try {
              const res = await fetch('/api/auth/google', {
                method: 'POST',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({ credential: response.credential }),
              });

              if (!res.ok) {
                const data = await res.json().catch(() => ({}));
                throw new Error(data.error || 'Erro ao autenticar com o Google.');
              }

              const data = await res.json();
              localStorage.setItem('wishlist_auth_token', data.token);
              onSuccess(data.user, data.token);
              onClose();
            } catch (err: unknown) {
              const msg = err instanceof Error ? err.message : 'Erro na autenticação com o Google';
              setErrorMsg(msg);
            } finally {
              setIsLoading(false);
            }
          },
          auto_select: false,
          cancel_on_tap_outside: true,
        });

        if (googleBtnRef.current) {
          googleBtnRef.current.innerHTML = '';
          window.google.accounts.id.renderButton(googleBtnRef.current, {
            theme: 'outline',
            size: 'large',
            width: 320,
            text: 'continue_with',
            shape: 'pill',
            locale: 'pt-BR',
          });
        }
      }
    };

    if (window.google?.accounts?.id) {
      setupGoogle();
    } else {
      const interval = setInterval(() => {
        if (window.google?.accounts?.id) {
          clearInterval(interval);
          clearTimeout(timeout);
          setupGoogle();
        }
      }, 300);
      const timeout = setTimeout(() => {
        clearInterval(interval);
        setGisFailed(true);
      }, 10000);
      return () => {
        clearInterval(interval);
        clearTimeout(timeout);
      };
    }
  }, [isOpen, clientId]);

  if (!isOpen) return null;

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center p-4 bg-black/60 backdrop-blur-sm animate-in fade-in duration-200">
      <div className="relative w-full max-w-md bg-surface rounded-2xl border border-border p-6 sm:p-8 shadow-paper space-y-6">
        {/* Close button */}
        <button
          onClick={onClose}
          className="absolute top-5 right-5 text-on-surface-variant hover:text-on-surface p-1 rounded-lg"
          aria-label="Fechar"
        >
          <X className="w-5 h-5" />
        </button>

        {/* Modal Header */}
        <div className="text-center space-y-2">
          <div className="w-12 h-12 rounded-2xl bg-primary/10 text-primary mx-auto flex items-center justify-center">
            <Mail className="w-6 h-6" />
          </div>
          <h2 className="font-serif text-2xl font-semibold text-on-surface">
            Acessar ou Solicitar Lista
          </h2>
          <p className="text-xs sm:text-sm text-on-surface-variant leading-relaxed">
            Faça login com sua conta Google para gerenciar sua lista ou solicitar acesso para criar sua própria wishlist.
          </p>
        </div>

        {/* Google Sign-in Official Container */}
        <div className="flex flex-col items-center justify-center min-h-[52px] py-1">
          <div ref={googleBtnRef} className="flex justify-center w-full min-h-[44px]" />
          
          {!gisLoaded && (
            <p className="text-xs text-on-surface-variant text-center">
              {gisFailed
                ? 'Não foi possível carregar o login do Google. Verifique sua conexão ou bloqueador de anúncios e recarregue a página.'
                : 'Carregando login do Google...'}
            </p>
          )}

          {isLoading && (
            <p className="text-xs text-primary font-medium animate-pulse mt-2">
              Validando credenciais com o Google...
            </p>
          )}
        </div>

        {errorMsg && (
          <div className="p-3 rounded-xl bg-red-500/10 border border-red-500/20 text-red-600 dark:text-red-400 text-xs">
            {errorMsg}
          </div>
        )}

        {/* Explanation footnote */}
        <div className="text-center pt-2 text-[11px] text-on-surface-variant/80 leading-relaxed border-t border-border/50">
          <ShieldCheck className="w-3.5 h-3.5 inline mr-1 text-primary" />
          E-mails pré-aprovados na Whitelist entram direto. Novos e-mails passam por aprovação de 1 clique do administrador.
        </div>
      </div>
    </div>
  );
};
