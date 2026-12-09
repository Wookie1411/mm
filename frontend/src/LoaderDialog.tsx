import { faTriangleExclamation } from '@fortawesome/free-solid-svg-icons';
import { FontAwesomeIcon } from '@fortawesome/react-fontawesome';
import {
  Alert,
  Anchor,
  Badge,
  Button,
  Checkbox,
  Group,
  Loader,
  Modal,
  ScrollArea,
  SegmentedControl,
  Select,
  Stack,
  Table,
  Text,
  TextInput,
  Tooltip,
} from '@mantine/core';
import { useEffect, useMemo, useState } from 'react';
import { httpErrorToHuman } from '@/api/axios.ts';
import { useToast } from '@/providers/ToastProvider.tsx';
import * as api from './api';
import ProjectIcon from './ProjectIcon';
import { Context, LoaderAlternative, LoaderPlan } from './types';
import { loaderLabel, PROVIDER_LABELS } from './util';

const TARGETS = [
  { value: 'fabric', label: 'Fabric' },
  { value: 'forge', label: 'Forge' },
  { value: 'neoforge', label: 'NeoForge' },
  { value: 'quilt', label: 'Quilt' },
  { value: 'vanilla', label: 'Vanilla (no mods)' },
];

const STATUS: Record<LoaderAlternative['status'], { label: string; color: string; hint: string }> = {
  keep: { label: 'Works as is', color: 'green', hint: 'This jar already supports the new loader and version.' },
  available: { label: 'Will be replaced', color: 'blue', hint: 'A version for the new loader is downloaded.' },
  manual: {
    label: 'Download by hand',
    color: 'yellow',
    hint: 'There is a version for the new loader, but its author blocks downloads through apps.',
  },
  missing: { label: 'No version', color: 'red', hint: 'Nothing for the new loader and Minecraft version.' },
  unknown: {
    label: 'Unrecognised',
    color: 'gray',
    hint: 'Not found on Modrinth or CurseForge, so it cannot be looked up.',
  },
};

type Filter = 'all' | 'problems';

function routeText(plan: LoaderPlan): string | null {
  const how = plan.switch.how;
  if (!how) return plan.switch.reason;
  if (how.route === 'jar') return 'Replaces the server jar and sets the version startup variables.';
  return `${
    how.moves ? `Moves this server to the ${how.egg} egg` : `Sets the ${how.egg} egg's version variables`
  }, picks the Java image this version needs and reinstalls the server with it. The server is offline until it finishes.`;
}

interface Props {
  server: string;
  context: Context;
  onClose: () => void;
  onStarted: () => void;
}

/** Install another mod loader (or vanilla) and see which installed mods have a version for it. */
export default function LoaderDialog({ server, context, onClose, onStarted }: Props) {
  const { addToast } = useToast();
  const detected = context.detected;
  const [loader, setLoader] = useState(
    TARGETS.find((t) => t.value !== detected.loader && t.value !== 'vanilla')?.value ?? 'fabric',
  );
  const [minecraft, setMinecraft] = useState(detected.game_version ?? context.game_versions[0] ?? '');
  const [loaderVersion, setLoaderVersion] = useState('');
  const [migrate, setMigrate] = useState(true);
  const [wipe, setWipe] = useState(false);
  const [plan, setPlan] = useState<LoaderPlan | null>(null);
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [starting, setStarting] = useState(false);
  const [allowing, setAllowing] = useState(false);
  const [filter, setFilter] = useState<Filter>('all');

  const request = { loader, minecraft, loader_version: loaderVersion.trim() || undefined, migrate, wipe };

  // a plan is only good for the choices it was made for
  useEffect(() => {
    setPlan(null);
    setError(null);
  }, [loader, minecraft, loaderVersion, migrate]);

  const check = async () => {
    setChecking(true);
    setError(null);
    try {
      setPlan(await api.loaderPlan(server, request));
    } catch (e) {
      setError(httpErrorToHuman(e));
    } finally {
      setChecking(false);
    }
  };

  const allowSwitching = async () => {
    setAllowing(true);
    try {
      await api.updateAdminSettings({ switch_eggs: true });
      addToast('Mod Manager may now move servers to another egg.', 'success');
      await check();
    } catch (e) {
      addToast(httpErrorToHuman(e), 'error');
    } finally {
      setAllowing(false);
    }
  };

  const start = async () => {
    setStarting(true);
    try {
      await api.loaderInstall(server, request);
      onStarted();
      onClose();
    } catch (e) {
      addToast(httpErrorToHuman(e), 'error');
    } finally {
      setStarting(false);
    }
  };

  const counts = useMemo(() => {
    const c: Record<string, number> = {};
    for (const m of plan?.mods ?? []) c[m.status] = (c[m.status] ?? 0) + 1;
    return c;
  }, [plan]);
  const problems = (counts.missing ?? 0) + (counts.unknown ?? 0) + (counts.manual ?? 0);
  const shown = (plan?.mods ?? []).filter((m) => filter === 'all' || !['keep', 'available'].includes(m.status));
  const label = loader === 'vanilla' ? 'Vanilla' : loaderLabel(loader);

  return (
    <Modal opened onClose={onClose} size='xl' centered title='Install a mod loader'>
      <Stack gap='sm'>
        <Text size='sm' c='dimmed'>
          This server runs {loaderLabel(detected.loader)} {detected.game_version ?? ''}. Pick the loader to install; Mod
          Manager checks which of your mods have a version for it.
        </Text>
        <Group align='flex-end' gap='sm' wrap='wrap'>
          <Select
            label='Loader'
            w={170}
            allowDeselect={false}
            value={loader}
            onChange={(v) => v && setLoader(v)}
            data={TARGETS.map((t) => ({
              ...t,
              label: `${t.label}${t.value === detected.loader ? ' (current)' : ''}`,
            }))}
          />
          <Select
            label='Minecraft version'
            w={160}
            searchable
            allowDeselect={false}
            value={minecraft}
            onChange={(v) => v && setMinecraft(v)}
            data={context.game_versions}
          />
          {loader !== 'vanilla' && (
            <TextInput
              label='Loader version'
              w={160}
              placeholder='newest'
              value={loaderVersion}
              onChange={(e) => setLoaderVersion(e.currentTarget.value)}
            />
          )}
          <Button variant='default' loading={checking} onClick={check}>
            {migrate ? 'Check mods' : 'Check'}
          </Button>
        </Group>

        <Checkbox
          label={`Carry the installed mods over to ${label}`}
          description='Each mod in /mods is replaced with its version for the new loader (from its own project, or the same mod on the other site). Mods without one are moved to a backup folder, not deleted.'
          checked={migrate}
          onChange={(e) => setMigrate(e.currentTarget.checked)}
        />

        {checking && (
          <Group gap='sm'>
            <Loader size='sm' />
            <Text size='sm' c='dimmed'>
              Looking up every installed mod for {label} {minecraft}…
            </Text>
          </Group>
        )}
        {error && <Alert color='red'>{error}</Alert>}

        {plan && (
          <>
            {!plan.switch.supported ? (
              <Alert color='yellow' icon={<FontAwesomeIcon icon={faTriangleExclamation} />}>
                {plan.switch.reason}
                {plan.switch.admin_can_allow && (
                  <Group gap='xs' mt='xs'>
                    <Button size='xs' variant='light' loading={allowing} onClick={allowSwitching}>
                      Allow it
                    </Button>
                    <Text size='xs' c='dimmed'>
                      You are a panel administrator: this lets Mod Manager change the server type for the whole panel.
                    </Text>
                  </Group>
                )}
              </Alert>
            ) : (
              <Text size='sm'>{routeText(plan)}</Text>
            )}
            {!plan.can_switch && (
              <Alert color='red'>
                Installing a loader needs the "Update startup", "Change Docker image" and "Reinstall" permissions.
              </Alert>
            )}
            {plan.warnings.map((w) => (
              <Alert key={w} color='yellow' py='xs'>
                {w}
              </Alert>
            ))}

            {migrate && plan.mods.length === 0 && (
              <Text size='sm' c='dimmed'>
                No mods in /mods, nothing to carry over.
              </Text>
            )}
            {migrate && plan.mods.length > 0 && (
              <>
                <Group justify='space-between'>
                  <Group gap={6}>
                    {(Object.keys(STATUS) as LoaderAlternative['status'][])
                      .filter((s) => counts[s])
                      .map((s) => (
                        <Badge key={s} color={STATUS[s].color} variant='light'>
                          {counts[s]} {STATUS[s].label.toLowerCase()}
                        </Badge>
                      ))}
                  </Group>
                  <SegmentedControl
                    size='xs'
                    value={filter}
                    onChange={(v) => setFilter(v as Filter)}
                    data={[
                      { value: 'all', label: `All (${plan.mods.length})` },
                      { value: 'problems', label: `Needs attention (${problems})` },
                    ]}
                  />
                </Group>
                <ScrollArea.Autosize mah={340}>
                  <Table verticalSpacing={6}>
                    <Table.Tbody>
                      {shown.map((m) => (
                        <Table.Tr key={m.file}>
                          <Table.Td w={36}>
                            <ProjectIcon url={m.icon_url} title={m.title} size={28} />
                          </Table.Td>
                          <Table.Td>
                            <Text size='sm' fw={500} lineClamp={1}>
                              {m.title}
                            </Text>
                            <Text size='xs' c='dimmed' lineClamp={1}>
                              {m.file}
                            </Text>
                          </Table.Td>
                          <Table.Td>
                            {m.version && m.status !== 'keep' ? (
                              <Text size='xs'>
                                {m.version.version_number}
                                {m.elsewhere && m.provider && (
                                  <Text span size='xs' c='dimmed'>
                                    {' '}
                                    · {m.project_title} on {PROVIDER_LABELS[m.provider]}
                                  </Text>
                                )}
                              </Text>
                            ) : m.page && m.status !== 'keep' ? (
                              <Anchor href={m.page} target='_blank' rel='noreferrer' size='xs'>
                                project page
                              </Anchor>
                            ) : null}
                          </Table.Td>
                          <Table.Td w={150} ta='right'>
                            <Tooltip label={STATUS[m.status].hint} multiline w={240}>
                              <Badge color={STATUS[m.status].color} variant='light'>
                                {STATUS[m.status].label}
                              </Badge>
                            </Tooltip>
                          </Table.Td>
                        </Table.Tr>
                      ))}
                    </Table.Tbody>
                  </Table>
                </ScrollArea.Autosize>
              </>
            )}

            <Checkbox
              color='red'
              label='Delete all server files first'
              description={
                plan.can_wipe
                  ? 'Reinstalls the server and deletes everything on it (worlds, configs, mods) first. The mods above are downloaded again for the new loader. Make a backup first.'
                  : 'Needs the "Reinstall" and "Delete files" permissions on this server.'
              }
              disabled={!plan.can_wipe}
              checked={wipe}
              onChange={(e) => setWipe(e.currentTarget.checked)}
            />

            <Text size='xs' c='dimmed'>
              Stop the server first. Worlds and configs stay unless you delete all files; make a backup anyway, since
              worlds made with one loader's mods may not load with another's.
            </Text>
          </>
        )}

        <Group justify='flex-end'>
          <Button variant='default' onClick={onClose}>
            Cancel
          </Button>
          <Button
            onClick={start}
            loading={starting}
            color={wipe ? 'red' : undefined}
            disabled={!plan || !plan.switch.supported || !plan.can_switch}
          >
            {wipe ? `Delete files and install ${label}` : `Install ${label}`}
          </Button>
        </Group>
      </Stack>
    </Modal>
  );
}
