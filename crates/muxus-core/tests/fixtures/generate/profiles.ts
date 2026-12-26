import type { FastifyInstance } from 'fastify';
import { z } from '../../../../../../muxus/server/node_modules/zod/index.js';
import type {
  OpenSshMetadataPatch,
  SavedHostProfile,
  SavedHostProfileInput,
  SavedHostProfilesResponse,
} from '../../../../../../muxus/shared/src/index.ts';
import {
  gnmiProfileSchema,
  netconfProfileSchema,
  rdpProfileSchema,
  serialProfileSchema,
  sshProfileSchema,
  telnetProfileSchema,
  vncProfileSchema,
  webProfileSchema,
} from '../../../../../../muxus/shared/src/ws-protocol.ts';
import type { AppContext } from '../../../../../../muxus/server/src/app.ts';
import { sendError } from '../../../../../../muxus/server/src/util/errors.ts';
import { metadataPatchSchema } from '../../../../../../muxus/server/src/routes/metadata-schema.ts';

/** The connection settings of a Muxus-owned host, whatever stores it. */
export const savedHostSessionProfileSchema = z.discriminatedUnion('kind', [
  // The keepalive fallback is an application preference each connect sends
  // for itself — never a stored connection field that could outvote it.
  // A link's host key fingerprint belongs to that one connect as well.
  sshProfileSchema.omit({ keepaliveIntervalSeconds: true, hostKeyFingerprint: true }),
  telnetProfileSchema,
  serialProfileSchema,
  rdpProfileSchema,
  vncProfileSchema,
  gnmiProfileSchema,
  netconfProfileSchema,
  webProfileSchema,
]);

export const savedProfileSchema = z.object({
  id: z.string().min(1).max(200).optional(),
  name: z.string().trim().min(1).max(200),
  profile: savedHostSessionProfileSchema,
});

/** Muxus-owned SSH, Telnet, serial, RDP, VNC, gNMI, NETCONF and web hosts. */
export function registerProfileRoutes(app: FastifyInstance, ctx: AppContext): void {
  app.get('/api/profiles', (): SavedHostProfilesResponse => ({
    profiles: ctx.database.listSavedHostProfiles(),
  }));

  app.put('/api/profiles', async (req, reply): Promise<SavedHostProfile | void> => {
    try {
      const parsed = savedProfileSchema.safeParse(req.body);
      if (!parsed.success) {
        return await reply.code(400).send({
          message: parsed.error.issues[0]?.message ?? 'invalid saved host',
        });
      }
      return ctx.database.saveSavedHostProfile(parsed.data satisfies SavedHostProfileInput);
    } catch (err) {
      return sendError(reply, err);
    }
  });

  app.patch('/api/profiles/:id/metadata', async (req, reply): Promise<SavedHostProfile | void> => {
    try {
      const { id } = req.params as { id: string };
      const parsed = metadataPatchSchema.safeParse(req.body);
      if (!parsed.success) {
        return await reply.code(400).send({
          message: parsed.error.issues[0]?.message ?? 'invalid metadata',
        });
      }
      return ctx.database.updateSavedHostMetadata(id, parsed.data satisfies OpenSshMetadataPatch);
    } catch (err) {
      return sendError(reply, err);
    }
  });

  app.delete('/api/profiles/:id', (req) => {
    const { id } = req.params as { id: string };
    return { deleted: ctx.database.deleteSavedHostProfile(id) };
  });
}
