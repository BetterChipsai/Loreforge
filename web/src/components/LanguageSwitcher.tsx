import { Languages } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import { Button } from '@/components/ui/button'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu'
import { currentLanguage, supportedLanguages } from '@/i18n'

export function LanguageSwitcher() {
  const { t, i18n } = useTranslation()
  const language = currentLanguage()

  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        {/* The visible code stays part of the accessible name (WCAG 2.5.3 Label in Name). */}
        <Button variant="ghost" size="sm">
          <Languages aria-hidden />
          <span className="sr-only">
            {t('language.label')}: {t(`language.${language}`)},{' '}
          </span>
          <span className="font-mono text-xs">{language}</span>
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent>
        <DropdownMenuLabel>{t('language.label')}</DropdownMenuLabel>
        <DropdownMenuRadioGroup
          value={language}
          onValueChange={(value) => {
            void i18n.changeLanguage(value)
          }}
        >
          {supportedLanguages.map((option) => (
            <DropdownMenuRadioItem key={option} value={option} lang={option}>
              {t(`language.${option}`)}
            </DropdownMenuRadioItem>
          ))}
        </DropdownMenuRadioGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  )
}
