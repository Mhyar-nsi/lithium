FROM node:22-alpine
WORKDIR /app
ENV NODE_ENV=production
COPY --chown=node:node package.json package-lock.json ./
RUN npm ci --omit=dev
COPY --chown=node:node server.js ./
RUN chmod -R a+rX /app
USER node
EXPOSE 3000
CMD ["node", "server.js"]
