FROM golang:1.24-alpine AS build
WORKDIR /src
COPY go.mod go.sum ./
RUN go mod download
COPY main.go ./
RUN CGO_ENABLED=0 go build -trimpath -ldflags="-s -w" -o /out/app .

FROM alpine:3.21
RUN adduser -D -H -u 10001 app
USER app
COPY --from=build /out/app /app
ENV PORT=3000
EXPOSE 3000
CMD ["/app"]
