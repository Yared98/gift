import React, { useState, useEffect, useMemo } from 'react';
import {
  Sparkles,
  X,
  Check,
  RefreshCw,
  ExternalLink,
  Star,
  LogIn,
  AlertCircle
} from 'lucide-react';
import { GiftKindToggle } from './GiftKindToggle';
import type { GiftKind, User, ScrapeResponse } from '../types';

interface QuickAddModalProps {
  isOpen: boolean;
  rawSharedText: string;
  currentUser: User | null;
  authToken: string;
  onClose: () => void;
  onOpenAuthModal: () => void;
  onGiftAdded: () => void;
  availableCategories?: string[];
}

export const extractUrlFromText = (text: string): string => {
  if (!text) return '';
  const urlMatch = text.match(/https?:\/\/[^\s]+/);
  return urlMatch ? urlMatch[0] : text.trim();
};

export const QuickAddModal: React.FC<QuickAddModalProps> = ({
  isOpen,
  rawSharedText,
  currentUser,
  authToken,
  onClose,
  onOpenAuthModal,
  onGiftAdded,
  availableCategories = [],
}) => {
  const [productUrl, setProductUrl] = useState('');
  const [kind, setKind] = useState<GiftKind>('item');
  const isStore = kind === 'store';
  const [title, setTitle] = useState('');
  const [scraped, setScraped] = useState({ title: '', siteName: '', imageUrl: '', logoUrl: '' });
  const [imageUrl, setImageUrl] = useState('');
  const [price, setPrice] = useState('');
  const [priority, setPriority] = useState<number>(2);
  const [category, setCategory] = useState('Tech & Games');
  const [customCategory, setCustomCategory] = useState('');
  const [notes, setNotes] = useState('');

  const [isLoading, setIsLoading] = useState(false);
  const [isSaving, setIsSaving] = useState(false);
  const [error, setError] = useState('');
  const [savedSuccess, setSavedSuccess] = useState(false);

  const BASE_CATEGORIES = [
    'Tech & Games',
    'Livros',
    'Casa & Café',
    'Vestuário',
    'Hobbies',
  ];

  const allCategories = useMemo(() => {
    const catMap = new Map<string, string>();
    BASE_CATEGORIES.forEach((c) => catMap.set(c.toLowerCase(), c));

    (availableCategories || []).forEach((c) => {
      const trimmed = (c || '').trim();
      if (trimmed && trimmed.toLowerCase() !== 'outros') {
        const lower = trimmed.toLowerCase();
        if (!catMap.has(lower)) {
          catMap.set(lower, trimmed.charAt(0).toUpperCase() + trimmed.slice(1));
        }
      }
    });

    return [...Array.from(catMap.values()), 'Outros'];
  }, [availableCategories]);

  useEffect(() => {
    if (!isOpen || !rawSharedText) return;

    if (rawSharedText.startsWith('{') && rawSharedText.endsWith('}')) {
      try {
        const parsed = JSON.parse(rawSharedText);
        setKind(parsed.kind === 'store' ? 'store' : 'item');
        setScraped({ title: '', siteName: '', imageUrl: '', logoUrl: '' });
        if (parsed.title) setTitle(parsed.title);
        if (parsed.productUrl) setProductUrl(parsed.productUrl);
        if (parsed.imageUrl) setImageUrl(parsed.imageUrl);
        if (parsed.price) setPrice(parsed.price);
        if (parsed.priority) setPriority(parsed.priority);
        if (parsed.category) {
          const matched = allCategories.find((c) => c.toLowerCase() === (parsed.category as string).toLowerCase());
          if (matched && matched !== 'Outros') {
            setCategory(matched);
            setCustomCategory('');
          } else {
            setCategory('Outros');
            setCustomCategory(parsed.category);
          }
        }
        if (parsed.notes) setNotes(parsed.notes);
        sessionStorage.removeItem('pending_quick_add');
        // Shared before signing in: the link data could not be fetched yet
        if (authToken && !parsed.title && !parsed.imageUrl && /^https?:\/\//.test(parsed.productUrl || '')) {
          handleScrapeUrl(parsed.productUrl, parsed.kind === 'store' ? 'store' : 'item');
        }
        return;
      } catch (_) {}
    }

    const extracted = extractUrlFromText(rawSharedText);
    setProductUrl(extracted);
    setKind('item');
    setScraped({ title: '', siteName: '', imageUrl: '', logoUrl: '' });
    setSavedSuccess(false);
    setError('');

    if (extracted.startsWith('http://') || extracted.startsWith('https://')) {
      if (authToken) {
        handleScrapeUrl(extracted, 'item');
      } else {
        setError('Entre na sua conta para preencher os dados do produto automaticamente.');
      }
    }
  }, [isOpen, rawSharedText, authToken]);

  // Troca o nome e a imagem preenchidos automaticamente (produto <-> loja), sem mexer no que a pessoa digitou
  const handleKindChange = (next: GiftKind) => {
    setKind(next);
    if (scraped.logoUrl) {
      if (next === 'store' && imageUrl === scraped.imageUrl) setImageUrl(scraped.logoUrl);
      if (next === 'item' && imageUrl === scraped.logoUrl) setImageUrl(scraped.imageUrl);
    }
    if (!scraped.siteName) return;
    if (next === 'store' && title === scraped.title) setTitle(scraped.siteName);
    if (next === 'item' && title === scraped.siteName) setTitle(scraped.title);
  };

  const handleScrapeUrl = async (urlToScrape: string, scrapeKind: GiftKind) => {
    setIsLoading(true);
    setError('');

    try {
      const res = await fetch('/api/scrape', {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          Authorization: `Bearer ${authToken}`,
        },
        body: JSON.stringify({ url: urlToScrape }),
      });

      if (!res.ok) {
        throw new Error('Não foi possível extrair dados automaticamente.');
      }

      const data: ScrapeResponse = await res.json();
      const forStore = scrapeKind === 'store';
      const scrapedTitle = forStore ? data.site_name || data.title : data.title;
      const scrapedImage = forStore ? data.logo_url || data.image_url : data.image_url;
      if (scrapedTitle) setTitle(scrapedTitle);
      if (scrapedImage) setImageUrl(scrapedImage);
      setScraped({
        title: data.title,
        siteName: data.site_name,
        imageUrl: data.image_url,
        logoUrl: data.logo_url,
      });
      if (data.price && data.price > 0) {
        setPrice(data.price.toFixed(2).replace('.', ','));
      }
    } catch (err) {
      console.warn('Scraping fallback:', err);
      setError('Não conseguimos carregar todos os dados automaticamente. Complete os campos abaixo.');
    } finally {
      setIsLoading(false);
    }
  };

  const handleSave = async (e?: React.FormEvent) => {
    if (e) e.preventDefault();
    if (!authToken || !currentUser) {
      onOpenAuthModal();
      return;
    }

    if (!title.trim()) {
      setError('Por favor, informe o título do presente.');
      return;
    }

    setIsSaving(true);
    setError('');

    let finalCategory = category;
    if (category === 'Outros') {
      const trimmed = customCategory.trim();
      if (trimmed) {
        const match = allCategories.find((c) => c.toLowerCase() === trimmed.toLowerCase());
        if (match && match !== 'Outros') {
          finalCategory = match;
        } else {
          finalCategory = trimmed.charAt(0).toUpperCase() + trimmed.slice(1);
        }
      } else {
        finalCategory = 'Outros';
      }
    }

    try {
      const parsedPrice = price ? parseFloat(price.replace(/\./g, '').replace(',', '.')) : 0.0;
      const res = await fetch('/api/user/gifts', {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          Authorization: `Bearer ${authToken}`,
        },
        body: JSON.stringify({
          kind,
          title: title.trim(),
          url: productUrl.trim(),
          image_url: imageUrl.trim(),
          price: isStore || isNaN(parsedPrice) ? 0.0 : parsedPrice,
          priority,
          category: finalCategory,
          notes: notes.trim(),
        }),
      });

      if (!res.ok) {
        throw new Error('Falha ao salvar presente.');
      }

      setSavedSuccess(true);
      onGiftAdded();
      setTimeout(() => {
        onClose();
      }, 1400);
    } catch (err) {
      console.error(err);
      setError('Erro ao salvar. Tente novamente.');
    } finally {
      setIsSaving(false);
    }
  };

  if (!isOpen) return null;

  return (
    <div className="fixed inset-0 z-50 flex items-end sm:items-center justify-center p-0 sm:p-4 bg-black/60 backdrop-blur-xs animate-in fade-in duration-200">
      <div
        className="w-full sm:max-w-lg bg-surface border border-border rounded-t-3xl sm:rounded-2xl shadow-2xl overflow-hidden max-h-[92vh] flex flex-col transition-all"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header with pill handle on mobile */}
        <div className="pt-3 pb-2 px-5 sm:p-5 border-b border-border/80 flex items-center justify-between">
          <div className="flex items-center gap-2">
            <span className="w-8 h-8 rounded-full bg-primary/10 text-primary flex items-center justify-center shrink-0">
              <Sparkles className="w-4 h-4" />
            </span>
            <div>
              <h3 className="font-serif text-lg font-semibold text-on-surface">
                Adicionar Presente Compartilhado
              </h3>
              <p className="text-xs text-on-surface-variant line-clamp-1">
                Recebido via compartilhamento rápido
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="w-8 h-8 rounded-full hover:bg-surface-low text-on-surface-variant flex items-center justify-center transition-colors"
          >
            <X className="w-5 h-5" />
          </button>
        </div>

        {/* Modal Body */}
        <div className="p-5 overflow-y-auto space-y-4 flex-1">
          {isLoading ? (
            <div className="py-12 text-center space-y-3">
              <RefreshCw className="w-8 h-8 text-primary animate-spin mx-auto" />
              <p className="text-sm font-medium text-on-surface">
                Buscando informações do produto... ✨
              </p>
              <p className="text-xs text-on-surface-variant max-w-xs mx-auto">
                Identificando título, foto e preço da loja
              </p>
            </div>
          ) : savedSuccess ? (
            <div className="py-10 text-center space-y-3">
              <div className="w-12 h-12 rounded-full bg-emerald-500/20 text-emerald-600 dark:text-emerald-400 flex items-center justify-center mx-auto">
                <Check className="w-6 h-6 stroke-[3]" />
              </div>
              <h4 className="font-serif text-xl font-semibold text-on-surface">
                Adicionado com Sucesso!
              </h4>
              <p className="text-xs text-on-surface-variant">
                {isStore ? 'A loja' : 'O produto'} já está na sua lista pessoal.
              </p>
            </div>
          ) : (
            <form onSubmit={handleSave} className="space-y-4">
              {error && (
                <div className="p-3 bg-amber-500/10 border border-amber-500/20 rounded-xl flex items-start gap-2.5 text-xs text-amber-600 dark:text-amber-400">
                  <AlertCircle className="w-4 h-4 shrink-0 mt-0.5" />
                  <span>{error}</span>
                </div>
              )}

              <GiftKindToggle value={kind} onChange={handleKindChange} />

              {/* Product Preview Card */}
              <div className="flex gap-3 p-3 bg-surface-low border border-border rounded-xl">
                <div className="w-20 h-20 rounded-lg bg-white dark:bg-zinc-900 border border-border shrink-0 overflow-hidden flex items-center justify-center">
                  {imageUrl ? (
                    <img
                      src={imageUrl}
                      alt={title}
                      className="w-full h-full object-contain p-1"
                      onError={() => setImageUrl('')}
                    />
                  ) : (
                    <span className="text-[10px] text-on-surface-variant/50">Sem foto</span>
                  )}
                </div>
                <div className="flex-1 min-w-0 flex flex-col justify-between">
                  <div>
                    <label className="block text-[10px] font-semibold text-on-surface-variant uppercase mb-0.5">
                      {isStore ? 'Nome da Loja *' : 'Nome do Produto *'}
                    </label>
                    <input
                      type="text"
                      required
                      value={title}
                      onChange={(e) => setTitle(e.target.value)}
                      placeholder={isStore ? 'Ex: Livraria da Vila' : 'Ex: Tênis Esportivo'}
                      className="w-full px-2 py-1 bg-surface border border-border rounded-lg text-xs font-medium text-on-surface focus:outline-none focus:border-primary"
                    />
                  </div>
                  <div className="flex items-center gap-2 mt-1">
                    <span className="text-xs font-mono font-bold text-primary">
                      {isStore ? 'Qualquer item' : price ? `R$ ${price}` : 'Sem preço'}
                    </span>
                    {productUrl && (
                      <a
                        href={productUrl}
                        target="_blank"
                        rel="noopener noreferrer"
                        className="text-[11px] text-on-surface-variant hover:text-primary flex items-center gap-0.5 truncate"
                      >
                        <ExternalLink className="w-3 h-3 shrink-0" />
                        <span className="truncate">Ver loja</span>
                      </a>
                    )}
                  </div>
                </div>
              </div>

              {/* Price & Priority Row */}
              <div className="grid grid-cols-2 gap-3">
                <div>
                  <label className="block text-[10px] font-semibold text-on-surface-variant uppercase mb-1">
                    {isStore ? 'Link da Loja' : 'Preço (R$)'}
                  </label>
                  <input
                    type={isStore ? 'url' : 'text'}
                    value={isStore ? productUrl : price}
                    onChange={(e) => (isStore ? setProductUrl : setPrice)(e.target.value)}
                    placeholder={isStore ? 'https://...' : '0,00'}
                    className="w-full h-9 px-3 bg-surface-low border border-border rounded-lg text-xs text-on-surface focus:outline-none focus:border-primary"
                  />
                </div>

                <div>
                  <label className="block text-[10px] font-semibold text-on-surface-variant uppercase mb-1">
                    Prioridade
                  </label>
                  <div className="flex items-center gap-1.5 h-9 px-2 bg-surface-low border border-border rounded-lg">
                    {[1, 2, 3].map((star) => (
                      <button
                        key={star}
                        type="button"
                        onClick={() => setPriority(star)}
                        className="p-1 text-on-surface-variant hover:text-amber-500 transition-colors"
                      >
                        <Star
                          className={`w-4 h-4 ${
                            star <= priority
                              ? 'fill-amber-400 text-amber-400'
                              : 'text-zinc-300 dark:text-zinc-700'
                          }`}
                        />
                      </button>
                    ))}
                    <span className="text-[10px] text-on-surface-variant ml-auto font-medium">
                      {priority === 3 ? 'Adoraria' : priority === 2 ? 'Gostaria' : 'Legal'}
                    </span>
                  </div>
                </div>
              </div>

              {/* Category */}
              <div>
                <label className="block text-[10px] font-semibold text-on-surface-variant uppercase mb-1">
                  Categoria
                </label>
                <select
                  value={category}
                  onChange={(e) => {
                    setCategory(e.target.value);
                    if (e.target.value !== 'Outros') {
                      setCustomCategory('');
                    }
                  }}
                  className="w-full h-9 px-3 bg-surface-low border border-border rounded-lg text-xs text-on-surface focus:outline-none focus:border-primary"
                >
                  {allCategories.map((c) => (
                    <option key={c} value={c}>
                      {c}
                    </option>
                  ))}
                </select>
                {category === 'Outros' && (
                  <input
                    type="text"
                    value={customCategory}
                    onChange={(e) => setCustomCategory(e.target.value)}
                    placeholder="Especifique a categoria..."
                    className="w-full h-9 px-3 mt-2 bg-surface-low border border-border rounded-lg text-xs text-on-surface focus:outline-none focus:border-primary"
                  />
                )}
              </div>

              {/* Notes / Observations */}
              <div>
                <label className="block text-[10px] font-semibold text-on-surface-variant uppercase mb-1">
                  Observações (opcional)
                </label>
                <input
                  type="text"
                  value={notes}
                  onChange={(e) => setNotes(e.target.value)}
                  placeholder="Ex: Tamanho M, cor preta..."
                  className="w-full h-9 px-3 bg-surface-low border border-border rounded-lg text-xs text-on-surface focus:outline-none focus:border-primary"
                />
              </div>

              {/* Action Buttons */}
              <div className="pt-2">
                {!currentUser ? (
                  <div className="space-y-2">
                    <div className="p-3 rounded-xl bg-primary/5 border border-primary/20 text-xs text-on-surface-variant flex items-center gap-2">
                      <LogIn className="w-4 h-4 text-primary shrink-0" />
                      <span>Conecte-se com sua conta Google para salvar este presente na sua lista.</span>
                    </div>
                    <button
                      type="button"
                      onClick={() => {
                        const effectiveCategory = category === 'Outros' && customCategory.trim()
                          ? (allCategories.find((c) => c.toLowerCase() === customCategory.trim().toLowerCase()) || (customCategory.trim().charAt(0).toUpperCase() + customCategory.trim().slice(1)))
                          : category;
                        sessionStorage.setItem('pending_quick_add', JSON.stringify({
                          kind, title, productUrl, imageUrl, price, priority, category: effectiveCategory, notes
                        }));
                        onOpenAuthModal();
                      }}
                      className="w-full h-11 bg-primary text-white rounded-xl text-sm font-semibold hover:bg-primary-hover transition-all flex items-center justify-center gap-2 shadow-sm"
                    >
                      <LogIn className="w-4 h-4" />
                      <span>Entrar com Google e Salvar</span>
                    </button>
                  </div>
                ) : (
                  <button
                    type="submit"
                    disabled={isSaving || !title.trim()}
                    className="w-full h-11 bg-primary text-white rounded-xl text-sm font-semibold hover:bg-primary-hover disabled:opacity-50 transition-all flex items-center justify-center gap-2 shadow-sm"
                  >
                    {isSaving ? (
                      <>
                        <RefreshCw className="w-4 h-4 animate-spin" />
                        <span>Salvando na lista...</span>
                      </>
                    ) : (
                      <>
                        <Check className="w-4 h-4" />
                        <span>Confirmar e Salvar</span>
                      </>
                    )}
                  </button>
                )}
              </div>
            </form>
          )}
        </div>
      </div>
    </div>
  );
};
